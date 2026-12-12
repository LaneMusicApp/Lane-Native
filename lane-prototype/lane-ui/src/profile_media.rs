use crate::{App, Auth, MainWindow, State, account::Command};
use image::{DynamicImage, ImageReader, imageops::FilterType};
use lane_platform::account::AccountClient;
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer};
use std::{cell::RefCell, io::Cursor, rc::Rc, sync::mpsc::Sender};

pub(super) struct Action {
    banner: bool,
    bytes: Vec<u8>,
}

pub(super) type Response = Result<(bool, String), &'static str>;

pub(super) fn perform(client: &mut AccountClient, action: Action) -> Response {
    let url = if action.banner {
        client.upload_banner(&action.bytes)
    } else {
        client
            .upload_avatar(&action.bytes)
            .map(|user| user.avatar_url.unwrap_or_default())
    }
    .map_err(|e| e.message())?;
    Ok((action.banner, url))
}

fn decode(bytes: Vec<u8>) -> Option<DynamicImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    Some(reader.decode().ok()?.thumbnail(1600, 1600))
}

fn display(image: &DynamicImage) -> Image {
    let rgba = image.to_rgba8();
    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
    ))
}

pub(super) fn reset(auth: &Auth) {
    auth.set_media_busy(false);
    auth.set_media_message("".into());
    auth.set_crop(Image::default());
}

pub(super) fn apply(ui: &MainWindow, state: &mut State, response: Response) {
    let auth = ui.global::<Auth>();
    auth.set_media_busy(false);
    match response {
        Ok((banner, url)) => {
            let Some(catalog) = &state.catalog else {
                return;
            };
            let url = catalog.profile_media_url(&url);
            if url.is_empty() {
                auth.set_media_message("Could not load this image.".into());
                return;
            }
            let app = ui.global::<App>();
            let mut card = app.get_account_profile();
            if banner {
                card.banner_slot = state.register_cover(&format!("profile-banner:{url}"));
            } else {
                card.avatar_slot = state.register_cover(&url);
            }
            app.set_account_profile(card);
        }
        Err(error) => auth.set_media_message(error.into()),
    }
}

pub(super) fn install(ui: &MainWindow, state: Rc<RefCell<State>>, commands: Sender<Command>) {
    let auth = ui.global::<Auth>();
    auth.on_is_media_owner({
        let state = state.clone();
        move |owner| state.borrow().desktop.account_owner() == Some(owner.as_str())
    });
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    auth.on_pick_media({
        let weak = ui.as_weak();
        let state = state.clone();
        move |banner| {
            let Some(ui) = weak.upgrade() else { return };
            let auth = ui.global::<Auth>();
            let Some(owner) = state.borrow().desktop.account_owner().map(str::to_owned) else {
                return;
            };
            if auth.get_media_busy() || auth.get_locked() {
                return;
            }
            auth.set_media_busy(true);
            auth.set_media_message("".into());
            let weak = weak.clone();
            let _ = std::thread::Builder::new()
                .name("lane-profile-picker".into())
                .spawn(move || {
                    let path = rfd::FileDialog::new()
                        .add_filter("Image", &["png", "jpg", "jpeg", "webp"])
                        .pick_file();
                    let image = path.as_ref().and_then(|path| {
                        use std::io::Read;
                        let mut data = Vec::new();
                        let file = std::fs::File::open(path).ok()?;
                        if !file.metadata().ok()?.is_file() {
                            return None;
                        }
                        file.take(20 * 1024 * 1024 + 1)
                            .read_to_end(&mut data)
                            .ok()?;
                        if data.len() > 20 * 1024 * 1024 {
                            return None;
                        }
                        decode(data)
                    });
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        let auth = ui.global::<Auth>();
                        if !auth.invoke_is_media_owner(owner.into()) {
                            return;
                        }
                        auth.set_media_busy(false);
                        if let Some(image) = image {
                            auth.set_crop_banner(banner);
                            auth.set_crop(display(&image));
                        } else if path.is_some() {
                            auth.set_media_message(
                                "Choose a JPEG, PNG or WebP under 20 MB.".into(),
                            );
                        }
                    });
                });
        }
    });
    auth.on_save_crop({
        let weak = ui.as_weak();
        move |x, y, w, h| {
            let Some(ui) = weak.upgrade() else { return };
            let auth = ui.global::<Auth>();
            let Some(owner) = state.borrow().desktop.account_owner().map(str::to_owned) else {
                return;
            };
            let Some(pixels) = auth.get_crop().to_rgba8() else {
                return;
            };
            let banner = auth.get_crop_banner();
            if x < 0
                || y < 0
                || w <= 0
                || h <= 0
                || (x + w) as u32 > pixels.width()
                || (y + h) as u32 > pixels.height()
            {
                return;
            }
            auth.set_media_busy(true);
            auth.set_crop(Image::default());
            let commands = commands.clone();
            let weak = weak.clone();
            let _ = std::thread::Builder::new()
                .name("lane-profile-encode".into())
                .spawn(move || {
                    let result = (|| {
                        let rgba = image::RgbaImage::from_raw(
                            pixels.width(),
                            pixels.height(),
                            pixels.as_bytes().to_vec(),
                        )?;
                        let cropped = DynamicImage::ImageRgba8(rgba)
                            .crop_imm(x as u32, y as u32, w as u32, h as u32);
                        let mut bytes = vec![];
                        let width = if banner { 1200 } else { 512 };
                        let image = cropped.resize(width, width, FilterType::Lanczos3).to_rgb8();
                        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 82)
                            .encode_image(&image)
                            .ok()?;
                        if bytes.len() > 500 * 1024 {
                            return None;
                        }
                        commands
                            .send(Command::ProfileMedia(
                                owner.clone(),
                                Action { banner, bytes },
                            ))
                            .ok()
                    })();
                    if result.is_none() {
                        let _ = weak.upgrade_in_event_loop(move |ui| {
                            let auth = ui.global::<Auth>();
                            if auth.invoke_is_media_owner(owner.into()) {
                                auth.set_media_busy(false);
                                auth.set_media_message("Could not save this image.".into());
                            }
                        });
                    }
                });
        }
    });
}
