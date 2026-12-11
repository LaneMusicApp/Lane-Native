use eframe::egui::{
    self, Button, Color32, ColorImage, Context, FontData, FontDefinitions, FontFamily, FontId,
    IconData, Image, Response, Stroke, TextStyle, TextureHandle, TextureOptions, Ui, Vec2,
};

pub const CANVAS: Color32 = Color32::BLACK;
pub const SURFACE: Color32 = Color32::from_rgb(9, 9, 11);
pub const PANEL: Color32 = Color32::from_rgb(11, 11, 13);
pub const BORDER: Color32 = Color32::from_rgb(22, 22, 25);
pub const HOVER: Color32 = Color32::from_rgb(29, 29, 32);
pub const MUTED: Color32 = Color32::from_rgb(160, 160, 168);
pub const TEXT: Color32 = Color32::from_rgb(249, 249, 250);
pub const ERROR: Color32 = Color32::from_rgb(255, 152, 152);

pub fn apply(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "Inter".into(),
        FontData::from_static(include_bytes!(
            "../../lane-ui/assets/fonts/Inter-VariableFont.ttf"
        ))
        .into(),
    );
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "Inter".into());
    ctx.set_fonts(fonts);
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        for (kind, size) in [
            (TextStyle::Heading, 30.),
            (TextStyle::Body, 14.),
            (TextStyle::Button, 14.),
            (TextStyle::Small, 12.),
        ] {
            style.text_styles.insert(kind, FontId::proportional(size));
        }
        style.spacing.item_spacing = egui::vec2(8., 7.);
        let visuals = &mut style.visuals;
        visuals.panel_fill = CANVAS;
        visuals.window_fill = PANEL;
        visuals.extreme_bg_color = SURFACE;
        visuals.faint_bg_color = SURFACE;
        visuals.override_text_color = Some(TEXT);
        visuals.error_fg_color = ERROR;
        visuals.widgets.inactive.bg_fill = SURFACE;
        visuals.widgets.inactive.weak_bg_fill = SURFACE;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1., BORDER);
        visuals.widgets.hovered.bg_fill = HOVER;
        visuals.widgets.hovered.weak_bg_fill = HOVER;
        visuals.widgets.hovered.bg_stroke = Stroke::new(1., MUTED.gamma_multiply(0.45));
        visuals.widgets.active.bg_fill = HOVER;
        visuals.widgets.active.weak_bg_fill = HOVER;
        visuals.selection.bg_fill = Color32::from_rgb(44, 44, 49);
        visuals.selection.stroke = Stroke::new(1., TEXT);
        visuals.window_stroke = Stroke::new(1., BORDER);
    });
}

macro_rules! icons {
    ($($field:ident: $file:literal),+ $(,)?) => {
        pub struct Icons { $(pub $field: TextureHandle),+ }

        impl Icons {
            pub fn load(ctx: &Context) -> Result<Self, String> {
                Ok(Self {
                    $($field: ctx.load_texture($file, svg(include_bytes!(concat!(
                        "../../lane-ui/ui/icons/", $file, ".svg")), 64)?, TextureOptions::LINEAR)),+
                })
            }
        }
    };
}

icons! {
    logo: "logo", home: "home", library: "library", search: "search", settings: "settings",
    back: "arrow-left", next: "next", previous: "previous", play: "play", pause: "pause",
    queue: "queue", volume: "volume", mute: "mute", music: "music", upload: "upload",
    repeat: "repeat", repeat_one: "repeat-one", shuffle: "shuffle",
}

pub fn window_icon() -> Result<IconData, String> {
    let icon = svg(include_bytes!("../../lane-ui/ui/icons/logo.svg"), 64)?;
    Ok(IconData {
        rgba: icon
            .pixels
            .iter()
            .flat_map(|pixel| pixel.to_srgba_unmultiplied())
            .collect(),
        width: icon.width() as u32,
        height: icon.height() as u32,
    })
}

pub(crate) fn svg(bytes: &[u8], size: u32) -> Result<ColorImage, String> {
    use resvg::{
        tiny_skia::{Pixmap, Transform},
        usvg::{Options, Tree},
    };

    let tree = Tree::from_data(bytes, &Options::default()).map_err(|error| error.to_string())?;
    let mut pixmap = Pixmap::new(size, size).ok_or("Could not allocate icon buffer")?;
    let bounds = tree.size();
    let scale = size as f32 / bounds.width().max(bounds.height());
    let transform = Transform::from_row(
        scale,
        0.,
        0.,
        scale,
        (size as f32 - bounds.width() * scale) / 2.,
        (size as f32 - bounds.height() * scale) / 2.,
    );
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    Ok(ColorImage::from_rgba_premultiplied(
        [size as usize, size as usize],
        pixmap.data(),
    ))
}

pub fn icon(texture: &TextureHandle, size: f32, label: &str) -> Image<'static> {
    Image::new((texture.id(), Vec2::splat(size))).alt_text(label)
}

pub fn icon_button(ui: &mut Ui, texture: &TextureHandle, label: &str, active: bool) -> Response {
    ui.add_sized(
        [34., 32.],
        Button::image(icon(texture, 18., label))
            .selected(active)
            .frame(active),
    )
    .on_hover_text(label)
}
