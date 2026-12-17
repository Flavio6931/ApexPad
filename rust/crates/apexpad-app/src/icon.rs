//! Decodificación embebida del icono oficial ApexPad.ico y los iconos PNG blancos de la interfaz clásica.

use std::io::Cursor;

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};

static ICON_BYTES: &[u8] = include_bytes!("../../../../ApexPad/ApexPad.ico");
static ICON_TRAY_COLOR: &[u8] = include_bytes!("../../../../ApexPad/Resources/ApexPadTray.ico");
static ICON_TRAY_WHITE: &[u8] =
    include_bytes!("../../../../ApexPad/Resources/ApexPadTray_White.ico");
static ICON_TRAY_BLACK: &[u8] =
    include_bytes!("../../../../ApexPad/Resources/ApexPadTray_Black.ico");
static PNG_NEW_PROFILE: &[u8] = include_bytes!("../../../../ApexPad/Resources/newprofile_white.png");
static PNG_EDIT: &[u8] = include_bytes!("../../../../ApexPad/Resources/edit_white.png");
static PNG_DELETE: &[u8] = include_bytes!("../../../../ApexPad/Resources/delete_white.png");
static PNG_COPY: &[u8] = include_bytes!("../../../../ApexPad/Resources/copy_white.png");
static PNG_IMPORT: &[u8] = include_bytes!("../../../../ApexPad/Resources/import_white.png");
static PNG_EXPORT: &[u8] = include_bytes!("../../../../ApexPad/Resources/export_white.png");
static PNG_USB: &[u8] = include_bytes!("../../../../ApexPad/Resources/USB_white.png");
static PNG_BT: &[u8] = include_bytes!("../../../../ApexPad/Resources/BT_white.png");
static PNG_KEY: &[u8] = include_bytes!("../../../../ApexPad/Resources/key-solid_white.png");
static PNG_CANCEL: &[u8] = include_bytes!("../../../../ApexPad/Resources/cancel_white.png");

static PNG_PAD_BASE: &[u8] = include_bytes!("../../../../ApexPad/Resources/PadConfig.png");
static PNG_PAD_LIGHTBAR: &[u8] = include_bytes!("../../../../ApexPad/Resources/PadLightbar.png");
static PNG_PAD_CROSS: &[u8] = include_bytes!("../../../../ApexPad/Resources/PadConfig_Cross.png");
static PNG_PAD_CIRCLE: &[u8] = include_bytes!("../../../../ApexPad/Resources/PadConfig_Circle.png");
static PNG_PAD_SQUARE: &[u8] = include_bytes!("../../../../ApexPad/Resources/PadConfig_Square.png");
static PNG_PAD_TRIANGLE: &[u8] =
    include_bytes!("../../../../ApexPad/Resources/PadConfig_Triangle.png");
static PNG_PAD_L1: &[u8] = include_bytes!("../../../../ApexPad/Resources/PadConfig_L1.png");
static PNG_PAD_R1: &[u8] = include_bytes!("../../../../ApexPad/Resources/PadConfig_R1.png");
static PNG_PAD_L2: &[u8] = include_bytes!("../../../../ApexPad/Resources/PadConfig_L2.png");
static PNG_PAD_R2: &[u8] = include_bytes!("../../../../ApexPad/Resources/PadConfig_R2.png");
static PNG_PAD_SHARE: &[u8] = include_bytes!("../../../../ApexPad/Resources/PadConfig_Share.png");
static PNG_PAD_OPTIONS: &[u8] =
    include_bytes!("../../../../ApexPad/Resources/PadConfig_options.png");
static PNG_PAD_PS: &[u8] = include_bytes!("../../../../ApexPad/Resources/PadConfig_PS.png");
static PNG_PAD_LS: &[u8] = include_bytes!("../../../../ApexPad/Resources/PadConfig_LS.png");
static PNG_PAD_RS: &[u8] = include_bytes!("../../../../ApexPad/Resources/PadConfig_RS.png");
static PNG_PAD_UP: &[u8] = include_bytes!("../../../../ApexPad/Resources/PadConfig_Up.png");
static PNG_PAD_DOWN: &[u8] = include_bytes!("../../../../ApexPad/Resources/PadConfig_Down.png");
static PNG_PAD_LEFT: &[u8] = include_bytes!("../../../../ApexPad/Resources/PadConfig_Left.png");
static PNG_PAD_RIGHT: &[u8] = include_bytes!("../../../../ApexPad/Resources/PadConfig_Right.png");
static PNG_PAD_TOUCH_LEFT: &[u8] =
    include_bytes!("../../../../ApexPad/Resources/PadConfig_TouchLeft.png");
static PNG_PAD_TOUCH_RIGHT: &[u8] =
    include_bytes!("../../../../ApexPad/Resources/PadConfig_TouchRight.png");
static PNG_PAD_TOUCH_UPPER: &[u8] =
    include_bytes!("../../../../ApexPad/Resources/PadConfig_TouchUpper.png");
static PNG_PAD_TOUCH_MULTI: &[u8] =
    include_bytes!("../../../../ApexPad/Resources/PadConfig_TouchMulti.png");
static PNG_SIZE: &[u8] = include_bytes!("../../../../ApexPad/Resources/size.png");

/// Imagen RGBA decodificada del icono embebido.
pub struct DecodedIcon {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Decodifica el tamaño más cercano a `preferred_size` desde un buffer `.ico` embebido.
fn decode_ico_bytes(bytes: &[u8], preferred_size: u32) -> Option<DecodedIcon> {
    let dir = ico::IconDir::read(Cursor::new(bytes)).ok()?;
    let entry = dir
        .entries()
        .iter()
        .min_by_key(|e| e.width().abs_diff(preferred_size))?;
    let image = entry.decode().ok()?;
    Some(DecodedIcon {
        rgba: image.rgba_data().to_vec(),
        width: image.width(),
        height: image.height(),
    })
}

/// Decodifica el tamaño más cercano a `preferred_size` desde `ApexPad.ico` embebido en el binario.
pub fn load_embedded_icon(preferred_size: u32) -> Option<DecodedIcon> {
    decode_ico_bytes(ICON_BYTES, preferred_size)
}

/// Devuelve el icono de bandeja para `settings.icon_choice`:
/// `0`=Predeterminado (`ApexPad.ico`), `1`=Color (`ApexPadTray.ico`), `2`=Blanco, `3`=Negro,
/// `4`=Batería (RGBA 32×32 dinámico proporcional a `battery_pct` con marca ámbar de carga).
pub fn load_tray_icon_for_choice(
    choice: u8,
    battery_pct: Option<u8>,
    charging: bool,
) -> Option<DecodedIcon> {
    match choice {
        0 => decode_ico_bytes(ICON_BYTES, 32),
        1 => decode_ico_bytes(ICON_TRAY_COLOR, 32).or_else(|| decode_ico_bytes(ICON_BYTES, 32)),
        2 => decode_ico_bytes(ICON_TRAY_WHITE, 32).or_else(|| decode_ico_bytes(ICON_BYTES, 32)),
        3 => decode_ico_bytes(ICON_TRAY_BLACK, 32).or_else(|| decode_ico_bytes(ICON_BYTES, 32)),
        4 => Some(generate_battery_tray_icon(battery_pct, charging)),
        _ => decode_ico_bytes(ICON_BYTES, 32),
    }
}

/// Genera un icono RGBA `32×32` limpio con contorno de pila, relleno proporcional e indicador ámbar de carga.
fn generate_battery_tray_icon(battery_pct: Option<u8>, charging: bool) -> DecodedIcon {
    const W: usize = 32;
    const H: usize = 32;
    const SHADOW: [u8; 4] = [14, 20, 34, 225];
    const FRAME: [u8; 4] = [235, 240, 248, 255];
    const CAVITY: [u8; 4] = [18, 24, 38, 235];
    const FILL_GREEN: [u8; 4] = [34, 197, 94, 255];
    const FILL_YELLOW: [u8; 4] = [234, 179, 8, 255];
    const FILL_RED: [u8; 4] = [239, 68, 68, 255];
    const FILL_GRAY: [u8; 4] = [130, 142, 160, 255];
    const CHARGE_AMBER: [u8; 4] = [251, 191, 36, 255];

    let mut rgba = vec![0u8; W * H * 4];
    let put_px = |buf: &mut [u8], x: usize, y: usize, col: [u8; 4]| {
        if x < W && y < H {
            let idx = (y * W + x) * 4;
            buf[idx..idx + 4].copy_from_slice(&col);
        }
    };
    let fill_rect = |buf: &mut [u8], x0: usize, y0: usize, x1: usize, y1: usize, col: [u8; 4]| {
        for y in y0..y1.min(H) {
            for x in x0..x1.min(W) {
                put_px(buf, x, y, col);
            }
        }
    };

    // Halo oscuro exterior de 1 px para legibilidad sobre barras de tareas claras y oscuras.
    fill_rect(&mut rgba, 10, 1, 22, 5, SHADOW);
    fill_rect(&mut rgba, 5, 4, 27, 31, SHADOW);

    // Borne superior de la pila y contorno exterior de 2 px.
    fill_rect(&mut rgba, 11, 2, 21, 5, FRAME);
    fill_rect(&mut rgba, 6, 5, 26, 30, FRAME);

    // Cavidad interior oscura (x: 8..24, y: 7..28) y margen de 1 px hasta las barras de carga (x: 9..23, y: 8..27).
    fill_rect(&mut rgba, 8, 7, 24, 28, CAVITY);

    match battery_pct {
        Some(raw_pct) => {
            let pct = raw_pct.min(100);
            let fill_col = if pct > 50 {
                FILL_GREEN
            } else if pct > 20 {
                FILL_YELLOW
            } else {
                FILL_RED
            };
            const INNER_TOP: usize = 8;
            const INNER_BOTTOM: usize = 27;
            const INNER_HEIGHT: usize = INNER_BOTTOM - INNER_TOP; // 19 px
            let filled_rows = if pct == 0 {
                1usize
            } else {
                (((pct as usize) * INNER_HEIGHT + 50) / 100).clamp(1, INNER_HEIGHT)
            };
            let fill_y0 = INNER_BOTTOM - filled_rows;
            fill_rect(&mut rgba, 9, fill_y0, 23, INNER_BOTTOM, fill_col);
        }
        None => {
            // Sin mando conectado: guion neutro gris centrado dentro de la pila.
            fill_rect(&mut rgba, 11, 16, 21, 19, FILL_GRAY);
        }
    }

    // Marca ámbar de rayo cuando el mando está cargando.
    if charging {
        const BOLT_PIXELS: &[(usize, usize)] = &[
            (17, 10),
            (16, 11),
            (17, 11),
            (15, 12),
            (16, 12),
            (14, 13),
            (15, 13),
            (13, 14),
            (14, 14),
            (15, 14),
            (12, 15),
            (13, 15),
            (14, 15),
            (15, 15),
            (16, 15),
            (17, 15),
            (18, 15),
            (19, 15),
            (13, 16),
            (14, 16),
            (15, 16),
            (16, 16),
            (17, 16),
            (18, 16),
            (19, 16),
            (16, 17),
            (17, 17),
            (18, 17),
            (15, 18),
            (16, 18),
            (17, 18),
            (15, 19),
            (16, 19),
            (14, 20),
            (15, 20),
            (13, 21),
            (14, 21),
            (13, 22),
        ];

        // Borde oscuro de 1 px alrededor del rayo para destacar sobre verde/amarillo/rojo.
        for &(bx, by) in BOLT_PIXELS {
            for dy in -1isize..=1 {
                for dx in -1isize..=1 {
                    let nx = bx as isize + dx;
                    let ny = by as isize + dy;
                    if (8..24).contains(&nx) && (7..28).contains(&ny) {
                        put_px(&mut rgba, nx as usize, ny as usize, SHADOW);
                    }
                }
            }
        }
        for &(bx, by) in BOLT_PIXELS {
            put_px(&mut rgba, bx, by, CHARGE_AMBER);
        }
    }

    DecodedIcon {
        rgba,
        width: W as u32,
        height: H as u32,
    }
}

/// Texturas GPU cargadas una sola vez para los iconos originales de ApexPad.
pub struct UiIconAtlas {
    pub new_profile: TextureHandle,
    pub edit: TextureHandle,
    pub delete: TextureHandle,
    pub copy: TextureHandle,
    pub import: TextureHandle,
    pub export: TextureHandle,
    pub usb: TextureHandle,
    pub bt: TextureHandle,
    pub key: TextureHandle,
    pub cancel: TextureHandle,
}

impl UiIconAtlas {
    pub fn load(ctx: &egui::Context) -> Self {
        Self {
            new_profile: load_png_tex(ctx, "ico_new", PNG_NEW_PROFILE),
            edit: load_png_tex(ctx, "ico_edit", PNG_EDIT),
            delete: load_png_tex(ctx, "ico_del", PNG_DELETE),
            copy: load_png_tex(ctx, "ico_copy", PNG_COPY),
            import: load_png_tex(ctx, "ico_imp", PNG_IMPORT),
            export: load_png_tex(ctx, "ico_exp", PNG_EXPORT),
            usb: load_png_tex(ctx, "ico_usb", PNG_USB),
            bt: load_png_tex(ctx, "ico_bt", PNG_BT),
            key: load_png_tex(ctx, "ico_key", PNG_KEY),
            cancel: load_png_tex(ctx, "ico_cancel", PNG_CANCEL),
        }
    }
}

/// Texturas GPU del diagrama interactivo del mando y del icono de tamaño, cargadas bajo demanda al abrir el editor.
#[allow(dead_code)]
pub struct PadDiagramAtlas {
    pub base: TextureHandle,
    pub lightbar: TextureHandle,
    pub cross: TextureHandle,
    pub circle: TextureHandle,
    pub square: TextureHandle,
    pub triangle: TextureHandle,
    pub l1: TextureHandle,
    pub r1: TextureHandle,
    pub l2: TextureHandle,
    pub r2: TextureHandle,
    pub share: TextureHandle,
    pub options: TextureHandle,
    pub ps: TextureHandle,
    pub ls: TextureHandle,
    pub rs: TextureHandle,
    pub up: TextureHandle,
    pub down: TextureHandle,
    pub left: TextureHandle,
    pub right: TextureHandle,
    pub touch_left: TextureHandle,
    pub touch_right: TextureHandle,
    pub touch_upper: TextureHandle,
    pub touch_multi: TextureHandle,
    pub size_icon: Option<TextureHandle>,
}

#[allow(dead_code)]
impl PadDiagramAtlas {
    /// Decodifica y sube a GPU las texturas del diagrama del mando únicamente cuando se abre el editor.
    pub fn load(ctx: &egui::Context) -> Self {
        Self {
            base: load_png_tex(ctx, "pad_base", PNG_PAD_BASE),
            lightbar: load_png_tex(ctx, "pad_lightbar", PNG_PAD_LIGHTBAR),
            cross: load_png_tex(ctx, "pad_cross", PNG_PAD_CROSS),
            circle: load_png_tex(ctx, "pad_circle", PNG_PAD_CIRCLE),
            square: load_png_tex(ctx, "pad_square", PNG_PAD_SQUARE),
            triangle: load_png_tex(ctx, "pad_triangle", PNG_PAD_TRIANGLE),
            l1: load_png_tex(ctx, "pad_l1", PNG_PAD_L1),
            r1: load_png_tex(ctx, "pad_r1", PNG_PAD_R1),
            l2: load_png_tex(ctx, "pad_l2", PNG_PAD_L2),
            r2: load_png_tex(ctx, "pad_r2", PNG_PAD_R2),
            share: load_png_tex(ctx, "pad_share", PNG_PAD_SHARE),
            options: load_png_tex(ctx, "pad_options", PNG_PAD_OPTIONS),
            ps: load_png_tex(ctx, "pad_ps", PNG_PAD_PS),
            ls: load_png_tex(ctx, "pad_ls", PNG_PAD_LS),
            rs: load_png_tex(ctx, "pad_rs", PNG_PAD_RS),
            up: load_png_tex(ctx, "pad_up", PNG_PAD_UP),
            down: load_png_tex(ctx, "pad_down", PNG_PAD_DOWN),
            left: load_png_tex(ctx, "pad_left", PNG_PAD_LEFT),
            right: load_png_tex(ctx, "pad_right", PNG_PAD_RIGHT),
            touch_left: load_png_tex(ctx, "pad_touch_left", PNG_PAD_TOUCH_LEFT),
            touch_right: load_png_tex(ctx, "pad_touch_right", PNG_PAD_TOUCH_RIGHT),
            touch_upper: load_png_tex(ctx, "pad_touch_upper", PNG_PAD_TOUCH_UPPER),
            touch_multi: load_png_tex(ctx, "pad_touch_multi", PNG_PAD_TOUCH_MULTI),
            // `size.png` es monocromo negro; se invierte RGB preservando alfa para verse nítido en tema oscuro.
            size_icon: decode_png_rgba_inverted_rgb(PNG_SIZE)
                .map(|img| ctx.load_texture("pad_size", img, TextureOptions::LINEAR)),
        }
    }
}

fn load_png_tex(ctx: &egui::Context, name: &str, bytes: &[u8]) -> TextureHandle {
    let img = decode_png_rgba(bytes)
        .unwrap_or_else(|| ColorImage::filled([16, 16], egui::Color32::TRANSPARENT));
    ctx.load_texture(name, img, TextureOptions::LINEAR)
}

fn decode_png_rgba_raw(bytes: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let raw = &buf[..info.buffer_size()];
    let w = info.width as usize;
    let h = info.height as usize;

    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => raw.to_vec(),
        png::ColorType::Rgb => raw
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|c| [c[0], c[1], c[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => raw
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|c| [c[0], c[0], c[0], c[1]])
            .collect(),
        png::ColorType::Grayscale => raw.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return None,
    };

    Some((w, h, rgba))
}

fn decode_png_rgba(bytes: &[u8]) -> Option<ColorImage> {
    let (w, h, rgba) = decode_png_rgba_raw(bytes)?;
    Some(ColorImage::from_rgba_unmultiplied([w, h], &rgba))
}

/// Decodifica un PNG monocromo invirtiendo canales RGB (`255 - c`) y conservando su canal alfa original.
#[allow(dead_code)]
fn decode_png_rgba_inverted_rgb(bytes: &[u8]) -> Option<ColorImage> {
    let (w, h, mut rgba) = decode_png_rgba_raw(bytes)?;
    for px in rgba.as_chunks_mut::<4>().0 {
        px[0] = 255 - px[0];
        px[1] = 255 - px[1];
        px[2] = 255 - px[2];
    }
    Some(ColorImage::from_rgba_unmultiplied([w, h], &rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_pad_diagram_pngs_decode_cleanly() {
        let assets: &[(&str, &[u8])] = &[
            ("PadConfig.png", PNG_PAD_BASE),
            ("PadLightbar.png", PNG_PAD_LIGHTBAR),
            ("PadConfig_Cross.png", PNG_PAD_CROSS),
            ("PadConfig_Circle.png", PNG_PAD_CIRCLE),
            ("PadConfig_Square.png", PNG_PAD_SQUARE),
            ("PadConfig_Triangle.png", PNG_PAD_TRIANGLE),
            ("PadConfig_L1.png", PNG_PAD_L1),
            ("PadConfig_R1.png", PNG_PAD_R1),
            ("PadConfig_L2.png", PNG_PAD_L2),
            ("PadConfig_R2.png", PNG_PAD_R2),
            ("PadConfig_Share.png", PNG_PAD_SHARE),
            ("PadConfig_options.png", PNG_PAD_OPTIONS),
            ("PadConfig_PS.png", PNG_PAD_PS),
            ("PadConfig_LS.png", PNG_PAD_LS),
            ("PadConfig_RS.png", PNG_PAD_RS),
            ("PadConfig_Up.png", PNG_PAD_UP),
            ("PadConfig_Down.png", PNG_PAD_DOWN),
            ("PadConfig_Left.png", PNG_PAD_LEFT),
            ("PadConfig_Right.png", PNG_PAD_RIGHT),
            ("PadConfig_TouchLeft.png", PNG_PAD_TOUCH_LEFT),
            ("PadConfig_TouchRight.png", PNG_PAD_TOUCH_RIGHT),
            ("PadConfig_TouchUpper.png", PNG_PAD_TOUCH_UPPER),
            ("PadConfig_TouchMulti.png", PNG_PAD_TOUCH_MULTI),
        ];

        for (name, bytes) in assets {
            let img = decode_png_rgba(bytes)
                .unwrap_or_else(|| panic!("Falló la decodificación de {name}"));
            let res = img.resolution();
            assert!(res[0] > 0 && res[1] > 0, "Dimensiones vacías en {name}");
        }

        let size_img = decode_png_rgba_inverted_rgb(PNG_SIZE)
            .expect("Falló la decodificación de size.png");
        assert_eq!(size_img.resolution(), [18, 18]);
        assert!(
            size_img
                .pixels()
                .iter()
                .any(|p| p.a() > 0 && p.r() == p.a() && p.g() == p.a() && p.b() == p.a()),
            "size.png invertido debe contener píxeles blancos visibles"
        );
    }

    #[test]
    fn pad_diagram_atlas_loads_all_textures_on_demand() {
        let ctx = egui::Context::default();
        let atlas = PadDiagramAtlas::load(&ctx);
        let handles = [
            &atlas.base,
            &atlas.lightbar,
            &atlas.cross,
            &atlas.circle,
            &atlas.square,
            &atlas.triangle,
            &atlas.l1,
            &atlas.r1,
            &atlas.l2,
            &atlas.r2,
            &atlas.share,
            &atlas.options,
            &atlas.ps,
            &atlas.ls,
            &atlas.rs,
            &atlas.up,
            &atlas.down,
            &atlas.left,
            &atlas.right,
            &atlas.touch_left,
            &atlas.touch_right,
            &atlas.touch_upper,
            &atlas.touch_multi,
        ];
        for tex in handles {
            let res = tex.resolution();
            assert!(res[0] > 0 && res[1] > 0);
        }
        assert!(
            atlas
                .size_icon
                .as_ref()
                .is_some_and(|t| t.resolution() == [18, 18]),
            "size_icon debe cargarse como textura 18x18"
        );
    }

    #[test]
    fn tray_icon_choices_0_through_4_render_valid_rgba() {
        let count_color = |icon: &DecodedIcon, target: [u8; 4]| -> usize {
            icon.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| **px == target)
                .count()
        };

        for (name, bytes) in [
            ("ApexPad.ico", ICON_BYTES),
            ("ApexPadTray.ico", ICON_TRAY_COLOR),
            ("ApexPadTray_White.ico", ICON_TRAY_WHITE),
            ("ApexPadTray_Black.ico", ICON_TRAY_BLACK),
        ] {
            let decoded = decode_ico_bytes(bytes, 32)
                .unwrap_or_else(|| panic!("Falló decodificación directa de {name}"));
            assert!(decoded.width > 0 && decoded.height > 0);
            assert_eq!(
                decoded.rgba.len(),
                (decoded.width * decoded.height * 4) as usize
            );
        }

        for choice in 0u8..=4 {
            let icon = load_tray_icon_for_choice(choice, Some(75), false)
                .unwrap_or_else(|| panic!("Falló carga de icono de bandeja choice={choice}"));
            assert!(icon.width > 0 && icon.height > 0);
            assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
        }

        let white = load_tray_icon_for_choice(2, None, false).expect("white");
        let black = load_tray_icon_for_choice(3, None, false).expect("black");
        assert_ne!(white.rgba, black.rgba);

        // Modo 4 (Batería): siempre 32x32, colores según porcentaje y marca ámbar al cargar.
        let no_pad = load_tray_icon_for_choice(4, None, false).expect("battery none");
        assert_eq!((no_pad.width, no_pad.height), (32, 32));
        assert!(count_color(&no_pad, [130, 142, 160, 255]) > 0);
        assert_eq!(count_color(&no_pad, [251, 191, 36, 255]), 0);

        let high = load_tray_icon_for_choice(4, Some(90), false).expect("battery high");
        let mid_high = load_tray_icon_for_choice(4, Some(55), false).expect("battery 55");
        let med = load_tray_icon_for_choice(4, Some(35), false).expect("battery med");
        let low = load_tray_icon_for_choice(4, Some(15), false).expect("battery low");
        let charging = load_tray_icon_for_choice(4, Some(80), true).expect("battery charging");

        assert!(count_color(&high, [34, 197, 94, 255]) > count_color(&mid_high, [34, 197, 94, 255]));
        assert!(count_color(&med, [234, 179, 8, 255]) > 0);
        assert!(count_color(&low, [239, 68, 68, 255]) > 0);
        assert!(count_color(&charging, [251, 191, 36, 255]) > 0);
    }
}
