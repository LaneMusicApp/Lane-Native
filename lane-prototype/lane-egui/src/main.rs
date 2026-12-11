#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod account_view;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod app;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod content;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod home_view;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod library_view;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod player;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod search_view;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod theme;

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::{
        io,
        path::PathBuf,
        sync::{Arc, Mutex},
    };

    use eframe::egui;

    let mut args = std::env::args_os().skip(1);
    let mut smoke = false;
    let mut search_fixture = None;
    let mut screenshot = None;
    let mut smoke_position = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--gpu-smoke") if !smoke => smoke = true,
            Some("--gpu-smoke-search") if !smoke => {
                smoke = true;
                search_fixture = Some(PathBuf::from(
                    args.next().ok_or("Expected an audio fixture path")?,
                ));
            }
            Some("--screenshot") if screenshot.is_none() => {
                screenshot = Some(PathBuf::from(
                    args.next().ok_or("Expected a PNG output path")?,
                ));
            }
            Some("--smoke-position") if smoke_position.is_none() => {
                let mut coordinate = || {
                    args.next()
                        .and_then(|arg| arg.to_str().and_then(|value| value.parse::<i32>().ok()))
                        .map(|value| value as f32)
                        .ok_or("Expected an integer coordinate")
                };
                smoke_position = Some([coordinate()?, coordinate()?]);
            }
            _ => {
                return Err(
                    "Usage: lane-egui [--gpu-smoke | --gpu-smoke-search AUDIO] [--screenshot PNG] [--smoke-position X Y]"
                        .into(),
                );
            }
        }
    }
    if (screenshot.is_some() || smoke_position.is_some()) && !smoke {
        return Err("--screenshot and --smoke-position require a GPU smoke mode".into());
    }
    let temp = smoke.then(tempfile::tempdir).transpose()?;
    let completion = Arc::new(Mutex::new(None));
    let launch = match &temp {
        Some(temp) => app::Launch::Smoke {
            search_fixture,
            media_root: temp.path().join("local-media"),
            screenshot,
            completion: Arc::clone(&completion),
        },
        None => app::Launch::Normal,
    };
    let mut viewport = egui::ViewportBuilder::default()
        .with_active(!smoke)
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size([840.0, 560.0])
        .with_icon(theme::window_icon().map_err(io::Error::other)?);
    if let Some(position) = smoke_position {
        viewport = viewport.with_position(position);
    }
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        persist_window: !smoke,
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "Lane",
        options,
        Box::new(move |cc| {
            let app = app::LaneApp::new(cc, launch).map_err(io::Error::other)?;
            Ok(Box::new(app))
        }),
    )?;
    if smoke {
        completion
            .lock()
            .expect("GPU smoke result")
            .take()
            .ok_or("The window closed before the smoke test completed")?
            .map_err(io::Error::other)?;
    }
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
fn main() {
    eprintln!("Lane egui is available on Windows, Linux and macOS. Use lane-ui on Android.");
}
