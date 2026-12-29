use crate::{director::lingo::datum::Datum, player::{bitmap::bitmap::PaletteRef, symbols::{builtin::BuiltInSymbol, symbol::Symbol}}, rendering::{render_stage_to_bitmap, with_renderer_mut}, rendering_gpu::Renderer};

use super::{
    bitmap::bitmap::{get_system_default_palette, Bitmap},
    DatumRef, DirPlayer, ScriptError,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StretchStyle {
    Meet,
    Fill,
    Stage,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StageLayout {
    pub canvas_width: u32,
    pub canvas_height: u32,
    pub stage_rect: [f64; 4],
    pub draw_rect: [f64; 4],
}

impl StageLayout {
    pub fn scale_x(&self, movie_width: f64) -> f64 {
        if movie_width <= 0.0 {
            1.0
        } else {
            (self.draw_rect[2] - self.draw_rect[0]).max(1.0) / movie_width
        }
    }

    pub fn scale_y(&self, movie_height: f64) -> f64 {
        if movie_height <= 0.0 {
            1.0
        } else {
            (self.draw_rect[3] - self.draw_rect[1]).max(1.0) / movie_height
        }
    }
}

fn stretch_style(player: &DirPlayer) -> StretchStyle {
    match player
        .external_params
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("swStretchStyle"))
        .map(|(_, value)| value.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("meet") => StretchStyle::Meet,
        Some("fill") => StretchStyle::Fill,
        Some("stage") => StretchStyle::Stage,
        _ => StretchStyle::None,
    }
}

/// Where the page wants the movie in a stage larger than it is (`swStretchHAlign`,
/// `swStretchVAlign`): the share of the free space in front of it. Unset is the
/// top left corner, as before.
fn stretch_align(player: &DirPlayer) -> (f64, f64) {
    let share = |name: &str| {
        match player
            .external_params
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("center") => 0.5,
            Some("right") | Some("bottom") => 1.0,
            _ => 0.0,
        }
    };
    (share("swStretchHAlign"), share("swStretchVAlign"))
}

/// The movie, `draw_width` x `draw_height`, placed in a stage of another size.
/// On whole pixels, and never past the left or top edge: a stage smaller than
/// the movie shows its top left part. `offset` (in stage pixels) moves the movie
/// the other way, so that another point of it is in the middle, as far as the
/// whole movie stays in the stage: Habbo's room pictures aren't all in the
/// middle of the movie, and some go on to the right of it.
fn align_in_stage(
    draw_width: f64,
    draw_height: f64,
    stage_width: u32,
    stage_height: u32,
    align: (f64, f64),
    offset: (f64, f64),
) -> StageLayout {
    let place = |space: f64, share: f64, offset: f64| {
        let space = space.max(0.0);
        (space * share - offset).clamp(0.0, space).floor()
    };
    let left = place(stage_width as f64 - draw_width, align.0, offset.0);
    let top = place(stage_height as f64 - draw_height, align.1, offset.1);
    // A movie placed in the page keeps its own coordinates, so its scripts are told its own size too:
    // they make pictures "as large as the stage", keep things inside it and cut photos out of
    // `(the stage).image`. `(the stage).pageRect` is how far the page goes.
    let stage_rect = if align == (0.0, 0.0) {
        [0.0, 0.0, stage_width as f64, stage_height as f64]
    } else {
        [0.0, 0.0, draw_width, draw_height]
    };
    StageLayout {
        canvas_width: stage_width,
        canvas_height: stage_height,
        stage_rect,
        draw_rect: [left, top, left + draw_width, top + draw_height],
    }
}

fn compute_stage_layout(
    movie_width: f64,
    movie_height: f64,
    stage_width: u32,
    stage_height: u32,
    style: StretchStyle,
) -> StageLayout {
    let movie_width = movie_width.max(1.0);
    let movie_height = movie_height.max(1.0);
    let stage_width = stage_width.max(1);
    let stage_height = stage_height.max(1);

    match style {
        StretchStyle::Meet => {
            let scale = f64::min(stage_width as f64 / movie_width, stage_height as f64 / movie_height);
            let draw_width = movie_width * scale;
            let draw_height = movie_height * scale;
            let left = ((stage_width as f64 - draw_width) / 2.0).max(0.0);
            let top = ((stage_height as f64 - draw_height) / 2.0).max(0.0);
            StageLayout {
                canvas_width: stage_width,
                canvas_height: stage_height,
                stage_rect: [0.0, 0.0, stage_width as f64, stage_height as f64],
                draw_rect: [left, top, left + draw_width, top + draw_height],
            }
        }
        StretchStyle::Fill => StageLayout {
            canvas_width: stage_width,
            canvas_height: stage_height,
            stage_rect: [0.0, 0.0, stage_width as f64, stage_height as f64],
            draw_rect: [0.0, 0.0, stage_width as f64, stage_height as f64],
        },
        StretchStyle::Stage => StageLayout {
            canvas_width: stage_width,
            canvas_height: stage_height,
            stage_rect: [0.0, 0.0, stage_width as f64, stage_height as f64],
            draw_rect: [0.0, 0.0, movie_width, movie_height],
        },
        StretchStyle::None => StageLayout {
            canvas_width: movie_width as u32,
            canvas_height: movie_height as u32,
            stage_rect: [0.0, 0.0, movie_width, movie_height],
            draw_rect: [0.0, 0.0, movie_width, movie_height],
        },
    }
}

/// `swStretchStyle=stage`: the stage is as large as the page makes it, and the movie is placed in it.
pub fn is_page_sized(player: &DirPlayer) -> bool {
    stretch_style(player) == StretchStyle::Stage
}

pub fn stage_layout(player: &DirPlayer) -> StageLayout {
    if stretch_style(player) == StretchStyle::Stage {
        // The page sizes the stage; a drawRect the movie sets only says how big
        // the movie is drawn in it (Habbo's large client: twice its size).
        let (width, height) = match player.stage_draw_rect {
            Some(r) => ((r[2] - r[0]).max(1.0), (r[3] - r[1]).max(1.0)),
            None => (player.movie.rect.width().max(1) as f64, player.movie.rect.height().max(1) as f64),
        };
        return align_in_stage(
            width,
            height,
            player.stage_size.0.max(1),
            player.stage_size.1.max(1),
            stretch_align(player),
            (
                player.stage_page_offset.0 * width / player.movie.rect.width().max(1) as f64,
                player.stage_page_offset.1 * height / player.movie.rect.height().max(1) as f64,
            ),
        );
    }
    if let Some(r) = player.stage_draw_rect {
        let width = (r[2] - r[0]).max(1.0) as u32;
        let height = (r[3] - r[1]).max(1.0) as u32;
        StageLayout {
            canvas_width: width,
            canvas_height: height,
            stage_rect: r,
            draw_rect: r,
        }
    } else {
        compute_stage_layout(
            player.movie.rect.width() as f64,
            player.movie.rect.height() as f64,
            player.stage_size.0,
            player.stage_size.1,
            stretch_style(player),
        )
    }
}

/// Dimensions of the stage canvas: explicit drawRect if Lingo set one,
/// otherwise the effective layout derived from `swStretchStyle`.
pub fn stage_canvas_dims(player: &DirPlayer) -> (u32, u32) {
    let layout = stage_layout(player);
    (layout.canvas_width, layout.canvas_height)
}

/// Stage content scale — ratio of the effective draw rect to the authored
/// movie rect.
pub fn stage_scale(player: &DirPlayer) -> (f64, f64) {
    let layout = stage_layout(player);
    let movie_w = player.movie.rect.width() as f64;
    let movie_h = player.movie.rect.height() as f64;
    if movie_w <= 0.0 || movie_h <= 0.0 { return (1.0, 1.0); }
    let sx = layout.scale_x(movie_w);
    let sy = layout.scale_y(movie_h);
    if (sx - 1.0).abs() < 1e-3 && (sy - 1.0).abs() < 1e-3 {
        (1.0, 1.0)
    } else {
        (sx, sy)
    }
}

/// Resize the renderer canvas to match the current drawRect. Sprites are
/// scaled per-rect via `get_concrete_sprite_render_rect` rather than via a
/// global projection transform — keeps text/bitmaps sharp at the target size.
pub fn apply_stage_draw_rect(player: &DirPlayer) {
    // The WebGL2 renderer is shared and belongs to the HOST stage. A nested
    // `#movie` sub-player is headless (rendered via render_stage_to_bitmap into
    // a bitmap), so it must never resize the shared renderer — doing so
    // reprojected the host's content to the sub's dimensions, zooming the whole
    // stage. Only the host (active id 0) owns the on-screen renderer.
    if unsafe { crate::player::ACTIVE_PLAYER_ID } != 0 {
        return;
    }
    let (draw_w, draw_h) = stage_canvas_dims(player);
    // 1x1 only occurs before any movie has loaded (movie.rect is 0x0, clamped).
    // Skip resizing to avoid triggering external canvas-size observers (e.g.
    // third-party embed wrappers that read the first canvas resize to infer
    // the player dimensions) before the real movie dimensions are known.
    if draw_w <= 1 && draw_h <= 1 {
        return;
    }
    with_renderer_mut(|renderer_opt| {
        if let Some(renderer) = renderer_opt {
            use crate::rendering_gpu::Renderer;
            renderer.set_size(draw_w, draw_h);
        }
    });
}

/// The part of the canvas `(the stage).image` stands for, in canvas pixels: all of it, or the movie's
/// own area when the page places the movie in a larger stage (`stretch_align`).
pub fn stage_image_area(player: &DirPlayer) -> (i32, i32, u32, u32) {
    let layout = stage_layout(player);
    if is_page_sized(player) && stretch_align(player) != (0.0, 0.0) {
        let [left, top, right, bottom] = layout.draw_rect;
        return (left as i32, top as i32, (right - left).max(1.0) as u32, (bottom - top).max(1.0) as u32);
    }
    (0, 0, layout.canvas_width, layout.canvas_height)
}

/// `(the stage).pageRect`, DirPlayer's own: the whole canvas in the movie's coordinates. The movie's
/// rectangle when the page doesn't make the stage larger than that.
fn page_rect(layout: &StageLayout, scale: (f64, f64)) -> [f64; 4] {
    let [left, top, _, _] = layout.draw_rect;
    [
        (-left / scale.0).round(),
        (-top / scale.1).round(),
        ((layout.canvas_width as f64 - left) / scale.0).round(),
        ((layout.canvas_height as f64 - top) / scale.1).round(),
    ]
}

/// Movie-space point to canvas pixels: the mapping `get_concrete_sprite_render_rect`
/// applies to sprite rects. Renderers that work in canvas pixels must map a
/// sprite's loc (its rotation and skew pivot) the same way, or a transformed
/// sprite turns around the wrong point once drawRect scales the movie.
pub fn movie_to_canvas_point(player: &DirPlayer, x: f64, y: f64) -> (f64, f64) {
    let (sx, sy) = stage_scale(player);
    let layout = stage_layout(player);
    (layout.draw_rect[0] + x * sx, layout.draw_rect[1] + y * sy)
}

/// Convert host-canvas pixel coords to movie-space coords, inverting the
/// drawRect scaling so Lingo's mouseH/mouseV and script-facing APIs see the
/// authored coordinate system.
pub fn canvas_to_movie_coords(player: &DirPlayer, x: f64, y: f64) -> (f64, f64) {
    let layout = stage_layout(player);
    let draw_w = (layout.draw_rect[2] - layout.draw_rect[0]).max(1.0);
    let draw_h = (layout.draw_rect[3] - layout.draw_rect[1]).max(1.0);
    let movie_w = player.movie.rect.width() as f64;
    let movie_h = player.movie.rect.height() as f64;
    if draw_w > 0.0 && draw_h > 0.0
        && movie_w > 0.0 && movie_h > 0.0
    {
        (
            (x - layout.draw_rect[0]) * movie_w / draw_w,
            (y - layout.draw_rect[1]) * movie_h / draw_h,
        )
    } else {
        (x, y)
    }
}

pub fn get_stage_prop(player: &mut DirPlayer, prop: Symbol) -> Result<Datum, ScriptError> {
    match prop.into_builtin() {
        // A window's `movie` property is the Movie playing in it (Director 11.5
        // Scripting Dictionary, Window object). The Stage is a window — see
        // `windowList`: "The Stage is also considered a window" — and it plays
        // the current movie, so `_player.windowList[1].movie` resolves to the
        // Movie object. AreaZero's `[M] Main.InitGlobals` stores it as
        // `gSystem[#parent]`.
        Some(BuiltInSymbol::Movie) => Ok(Datum::MovieRef),
        Some(BuiltInSymbol::Rect) => Ok(Datum::Rect(stage_layout(player).stage_rect, 0)),
        Some(BuiltInSymbol::DrawRect) => Ok(Datum::Rect(stage_layout(player).draw_rect, 0)),
        Some(BuiltInSymbol::SourceRect) => {
            // TODO where does this come from?
            Ok(Datum::Rect([0.0, 0.0, player.movie.rect.width() as f64, player.movie.rect.height() as f64], 0))
        }
        Some(BuiltInSymbol::BgColor) => Ok(Datum::ColorRef(player.bg_color.clone())),
        Some(BuiltInSymbol::Image) => {
            // `(the stage).image` is a *live, writable* handle to the stage
            // framebuffer (Director 11.5 Scripting Dictionary — drawing into
            // it via draw()/copyPixels()/fill() appears on screen). We back it
            // with one persistent bitmap reused across calls, so a cached
            // `theStage = (the stage).image` keeps accumulating draws (the
            // "imaging Lingo" engine pattern used by spectral-wizard et al.).
            //
            // While no script has drawn into it (`stage_image_dirty == false`),
            // we refresh its contents from the current render on every access
            // — this preserves the read-only snapshot behavior camera-capture
            // movies rely on. Once a draw marks it dirty, the renderer
            // composites it over the sprite output and we leave its pixels
            // alone here.
            let has_clean_existing = match player.stage_image {
                Some(existing) => {
                    player.bitmap_manager.get_bitmap(existing).is_some()
                        && player.stage_image_dirty
                }
                None => false,
            };
            // A dirty existing image is returned as-is; only build a fresh
            // render snapshot when we need to create or refresh (clean) it.
            // (capture_stage_bitmap runs a full draw_frame, so skip it when
            // possible.)
            if has_clean_existing {
                return Ok(Datum::BitmapRef(player.stage_image.unwrap()));
            }

            let mut snapshot = None;
            with_renderer_mut(|renderer_opt| {
                if let Some(renderer) = renderer_opt {
                    snapshot = Some(renderer.capture_stage_bitmap(player));
                }
            });
            let mut snapshot = snapshot.unwrap_or_else(|| {
                let layout = stage_layout(player);
                let w = layout.stage_rect[2] - layout.stage_rect[0];
                let h = layout.stage_rect[3] - layout.stage_rect[1];
                let mut bitmap = Bitmap::new(
                    w as u16,
                    h as u16,
                    32,
                    32,
                    0,
                    PaletteRef::BuiltIn(get_system_default_palette()),
                );
                render_stage_to_bitmap(player, &mut bitmap, None);
                bitmap
            });
            // The stage framebuffer is OPAQUE — Director's `(the stage).image`
            // has no alpha channel. `capture_stage_bitmap` flags its result
            // use_alpha=true, but if the persistent stage image keeps that
            // flag, `copyPixels` of an alpha source onto it writes transparent
            // pixels verbatim (as black) instead of skipping them — imaging-
            // Lingo movies that blit an alpha bubble/dialog onto the stage
            // (spectral-wizard: `theStage.copyPixels(talkBoxBuffer)`) then get
            // a black box around the shape. Force opaque so the alpha source's
            // transparent pixels are skipped and the scene shows through.
            snapshot.use_alpha = false;

            match player.stage_image {
                Some(existing) if player.bitmap_manager.get_bitmap(existing).is_some() => {
                    // Clean existing image — refresh from the live render so
                    // camera-capture reads see current sprite content.
                    if let Some(dst) = player.bitmap_manager.get_bitmap_mut(existing) {
                        *dst = snapshot;
                    }
                    Ok(Datum::BitmapRef(existing))
                }
                _ => {
                    let bitmap_id = player.bitmap_manager.add_bitmap(snapshot);
                    player.stage_image = Some(bitmap_id);
                    player.stage_image_dirty = false;
                    Ok(Datum::BitmapRef(bitmap_id))
                }
            }
        }
        Some(BuiltInSymbol::Name) => Ok(Datum::String("stage".to_string())),
        _ if prop.as_str().eq_ignore_ascii_case("pageRect") => {
            Ok(Datum::Rect(page_rect(&stage_layout(player), stage_scale(player)), 0))
        }
        _ if prop.as_str().eq_ignore_ascii_case("pageOffset") => {
            let (x, y) = player.stage_page_offset;
            Ok(Datum::Point([x, y], 0))
        }
        _ => return Err(ScriptError::new(format!("Invalid stage property {}", prop))),
    }
}

pub fn set_stage_prop(
    player: &mut DirPlayer,
    prop: Symbol,
    value: &DatumRef,
) -> Result<(), ScriptError> {
    match prop.into_builtin() {
        Some(BuiltInSymbol::Title) => {
            let value = player.get_datum(value).clone();
            player.title = value.string_value()?;
            Ok(())
        }
        Some(BuiltInSymbol::BgColor) => {
            let value = player.get_datum(value).clone();
            match value {
                Datum::ColorRef(color_ref) => {
                    player.bg_color = color_ref;
                }
                Datum::Int(i) => {
                    player.bg_color = super::sprite::ColorRef::PaletteIndex(i as u8);
                }
                _ => {
                    return Err(ScriptError::new(
                        "Color ref or integer expected for stage bgColor".to_string(),
                    ));
                }
            }
            Ok(())
        }
        Some(BuiltInSymbol::DrawRect | BuiltInSymbol::Rect) => {
            let value = player.get_datum(value).clone();
            match value {
                Datum::Rect(r, _) => {
                    let w = (r[2] - r[0]).max(1.0) as u32;
                    let h = (r[3] - r[1]).max(1.0) as u32;
                    if prop.into_builtin().unwrap() == BuiltInSymbol::DrawRect {
                        player.stage_draw_rect = Some(r);
                    }
                    if stretch_style(player) == StretchStyle::Stage {
                        // The stage keeps the page's size (see `stage_layout`).
                        apply_stage_draw_rect(player);
                        return Ok(());
                    }
                    player.stage_size = (w, h);
                    apply_stage_draw_rect(player);
                    crate::js_api::JsApi::dispatch_stage_size_changed(w, h, player.center_stage);
                    Ok(())
                }
                _ => Err(ScriptError::new(
                    "Rect expected for stage drawRect".to_string(),
                )),
            }
        }
        Some(BuiltInSymbol::SourceRect) => Ok(()),
        _ if prop.as_str().eq_ignore_ascii_case("pageOffset") => match player.get_datum(value) {
            Datum::Point([x, y], _) => {
                player.stage_page_offset = (*x, *y);
                Ok(())
            }
            _ => Err(ScriptError::new("Point expected for stage pageOffset".to_string())),
        },
        _ => {
            return Err(ScriptError::new(format!(
                "Cannot set stage property {}",
                prop
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{align_in_stage, compute_stage_layout, page_rect, StretchStyle};

    #[test]
    fn stretch_meet_letterboxes_inside_stage() {
        let layout = compute_stage_layout(640.0, 480.0, 1000, 1000, StretchStyle::Meet);
        assert_eq!(layout.canvas_width, 1000);
        assert_eq!(layout.canvas_height, 1000);
        assert_eq!(layout.stage_rect, [0.0, 0.0, 1000.0, 1000.0]);
        assert_eq!(layout.draw_rect, [0.0, 125.0, 1000.0, 875.0]);
    }

    #[test]
    fn stretch_fill_matches_container() {
        let layout = compute_stage_layout(640.0, 480.0, 1000, 600, StretchStyle::Fill);
        assert_eq!(layout.canvas_width, 1000);
        assert_eq!(layout.canvas_height, 600);
        assert_eq!(layout.stage_rect, [0.0, 0.0, 1000.0, 600.0]);
        assert_eq!(layout.draw_rect, [0.0, 0.0, 1000.0, 600.0]);
    }

    #[test]
    fn stretch_stage_resizes_stage_without_scaling_content() {
        let layout = compute_stage_layout(640.0, 480.0, 1000, 600, StretchStyle::Stage);
        assert_eq!(layout.canvas_width, 1000);
        assert_eq!(layout.canvas_height, 600);
        assert_eq!(layout.stage_rect, [0.0, 0.0, 1000.0, 600.0]);
        assert_eq!(layout.draw_rect, [0.0, 0.0, 640.0, 480.0]);
    }

    #[test]
    fn stretch_none_keeps_authored_movie_size() {
        let layout = compute_stage_layout(640.0, 480.0, 1000, 600, StretchStyle::None);
        assert_eq!(layout.canvas_width, 640);
        assert_eq!(layout.canvas_height, 480);
        assert_eq!(layout.stage_rect, [0.0, 0.0, 640.0, 480.0]);
        assert_eq!(layout.draw_rect, [0.0, 0.0, 640.0, 480.0]);
    }

    #[test]
    fn stage_alignment_centers_the_movie_on_whole_pixels() {
        let layout = align_in_stage(720.0, 540.0, 1281, 721, (0.5, 0.5), (0.0, 0.0));
        assert_eq!((layout.canvas_width, layout.canvas_height), (1281, 721));
        assert_eq!(layout.stage_rect, [0.0, 0.0, 720.0, 540.0]);
        assert_eq!(layout.draw_rect, [280.0, 90.0, 1000.0, 630.0]);
        assert_eq!(page_rect(&layout, (1.0, 1.0)), [-280.0, -90.0, 1001.0, 631.0]);
    }

    #[test]
    fn page_rect_is_in_movie_coordinates_also_at_twice_the_size() {
        let layout = align_in_stage(1440.0, 1080.0, 1920, 1200, (0.5, 0.5), (0.0, 0.0));
        assert_eq!(layout.stage_rect, [0.0, 0.0, 1440.0, 1080.0]);
        assert_eq!(page_rect(&layout, (2.0, 2.0)), [-120.0, -30.0, 840.0, 570.0]);
    }

    #[test]
    fn stage_alignment_defaults_to_the_corner_and_never_cuts_the_left_side() {
        assert_eq!(align_in_stage(720.0, 540.0, 1280, 720, (0.0, 0.0), (0.0, 0.0)).draw_rect, [0.0, 0.0, 720.0, 540.0]);
        assert_eq!(align_in_stage(720.0, 540.0, 600, 400, (0.5, 0.5), (0.0, 0.0)).draw_rect, [0.0, 0.0, 720.0, 540.0]);
    }

    #[test]
    fn page_offset_puts_another_point_in_the_middle_but_keeps_the_movie_in_the_stage() {
        let left = |width: u32, offset: f64| align_in_stage(720.0, 540.0, width, 700, (0.5, 0.5), (offset, 0.0)).draw_rect[0];
        // a picture from 0 to 960: its middle is 120 to the right of the movie's
        assert_eq!(left(1200, 120.0), 120.0);
        assert_eq!(left(1000, 120.0), 20.0);
        assert_eq!(left(800, 120.0), 0.0);
        assert_eq!(left(1200, -40.0), 280.0);
        assert_eq!(left(750, -40.0), 30.0);
        assert_eq!(left(700, 120.0), 0.0);
    }
}
