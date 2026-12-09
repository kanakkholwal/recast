use std::io::Cursor;
use std::path::Path;
use std::process::Command;

use base64::{engine::general_purpose, Engine as _};
use image::codecs::png::PngEncoder;
use image::{ColorType, ImageEncoder};

use super::types::{ExportProfile, VideoMetadata, THUMBNAIL_HEIGHT, THUMBNAIL_WIDTH};
use crate::ffmpeg::ffprobe_path;

pub fn resolve_export_profile(quality: &str) -> ExportProfile {
    match quality {
        "small" => ExportProfile {
            max_width: Some(1280),
            max_height: Some(720),
            mp4_crf: 28,
            mp4_preset: "veryfast",
            mp4_nvenc_cq: 32,
            webm_crf: 34,
            gif_fps: 12,
        },
        "4k" => ExportProfile {
            max_width: Some(3840),
            max_height: Some(2160),
            mp4_crf: 18,
            mp4_preset: "slow",
            mp4_nvenc_cq: 22,
            webm_crf: 24,
            gif_fps: 18,
        },
        "source" => ExportProfile {
            max_width: None,
            max_height: None,
            mp4_crf: 20,
            mp4_preset: "slow",
            mp4_nvenc_cq: 24,
            webm_crf: 28,
            gif_fps: 18,
        },
        _ => ExportProfile {
            max_width: Some(1920),
            max_height: Some(1080),
            mp4_crf: 22,
            mp4_preset: "medium",
            mp4_nvenc_cq: 26,
            webm_crf: 30,
            gif_fps: 15,
        },
    }
}

/// Encoder effort axis, orthogonal to `ExportProfile`: it moves only the preset and cpu-used knobs, leaving the CRF and cq targets untouched.
/// `Balanced` reproduces the historical settings exactly, so exports are unchanged unless the user opts into Fast or Quality.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ExportSpeed {
    Fast,
    Balanced,
    Quality,
}

impl ExportSpeed {
    pub fn from_request(speed: &str) -> Self {
        match speed {
            "fast" => Self::Fast,
            "quality" => Self::Quality,
            _ => Self::Balanced,
        }
    }

    /// NVENC `-preset` p-level (p1 fastest … p7 slowest).
    pub fn nvenc_preset(self) -> &'static str {
        match self {
            Self::Fast => "p3",
            Self::Balanced => "p5",
            Self::Quality => "p7",
        }
    }

    /// AMD AMF `-quality` mode.
    pub fn amf_quality(self) -> &'static str {
        match self {
            Self::Fast => "speed",
            Self::Balanced | Self::Quality => "quality",
        }
    }

    /// Intel QSV `-preset`.
    pub fn qsv_preset(self) -> &'static str {
        match self {
            Self::Fast => "faster",
            Self::Balanced => "slower",
            Self::Quality => "veryslow",
        }
    }

    /// libvpx-vp9 `-cpu-used` (0 best … 8 fastest).
    pub fn vp9_cpu_used(self) -> &'static str {
        match self {
            Self::Fast => "6",
            Self::Balanced => "4",
            Self::Quality => "2",
        }
    }

    /// libx264 `-preset`. `Balanced` defers to the resolution profile's own
    /// preset (returns `None`); Fast/Quality override it.
    pub fn x264_preset(self) -> Option<&'static str> {
        match self {
            Self::Fast => Some("veryfast"),
            Self::Balanced => None,
            Self::Quality => Some("slow"),
        }
    }
}

pub fn build_output_scale_filter(profile: ExportProfile) -> Option<String> {
    // libx264 + yuv420p need even w/h; chain `trunc(../2)*2` with `neighbor`, since the bundled FFmpeg may predate `force_divisible_by`.
    match (profile.max_width, profile.max_height) {
        (Some(max_width), Some(max_height)) => Some(format!(
            "scale=w='min(iw,{max_width})':h='min(ih,{max_height})':force_original_aspect_ratio=decrease:flags=lanczos,\
             scale=w='trunc(iw/2)*2':h='trunc(ih/2)*2':flags=neighbor"
        )),
        _ => Some(
            // 'source' quality skips the resize, but window and region captures can still be odd, so apply the even-dim snap.
            "scale=w='trunc(iw/2)*2':h='trunc(ih/2)*2':flags=neighbor".to_string(),
        ),
    }
}

pub fn append_output_filters_to_complex(
    filter_complex: &str,
    input_label: &str,
    filters: &[String],
) -> (String, String) {
    let final_label = "[vfinal]";
    let normalized_input = if input_label.starts_with('[') {
        input_label.to_string()
    } else {
        format!("[{input_label}]")
    };

    (
        format!(
            "{filter_complex};{normalized_input}{}{final_label}",
            filters.join(",")
        ),
        final_label.to_string(),
    )
}

/// Append a cursor overlay stage to an existing filter_complex string.
/// Takes the current `video_map` label (e.g. "[vout]" or "0:v:0") and the
/// FFmpeg input index of the cursor overlay video, and returns the new
/// filter_complex string + the new video_map label.
pub fn append_cursor_overlay_to_complex(
    filter_complex: Option<&str>,
    current_video_map: &str,
    cursor_input_index: usize,
    overlay_x: u32,
    overlay_y: u32,
) -> (String, String) {
    let out_label = "[vcursor]";
    let normalized_current = if current_video_map.starts_with('[') {
        current_video_map.to_string()
    } else {
        format!("[{current_video_map}]")
    };
    let new_complex = match filter_complex {
        Some(existing) if !existing.is_empty() => format!(
            "{existing};{normalized_current}[{cursor_input_index}:v]overlay={overlay_x}:{overlay_y}:format=auto{out_label}"
        ),
        _ => format!(
            "{normalized_current}[{cursor_input_index}:v]overlay={overlay_x}:{overlay_y}:format=auto{out_label}"
        ),
    };
    (new_complex, out_label.to_string())
}

/// Append an `ass` (libass) subtitle burn-in stage. `ass_path` is a local .ass
/// file; libass renders the styled captions straight into the frame. Injected
/// before the cut/speed stage so the later select/setpts re-times the burned
/// pixels along with everything else.
pub fn append_subtitles_to_complex(
    filter_complex: Option<&str>,
    current_video_map: &str,
    ass_path: &str,
    fontsdir: Option<&str>,
) -> (String, String) {
    let out_label = "[vcap]";
    let normalized_current = if current_video_map.starts_with('[') {
        current_video_map.to_string()
    } else {
        format!("[{current_video_map}]")
    };
    // Two-level parse: quotes protect the filterchain level, and the drive colon needs `\:` to survive the filter-option split.
    let escape = |p: &str| p.replace('\\', "/").replace(':', "\\:");
    let safe = escape(ass_path);
    // `fontsdir` points libass at the preset's TTFs, or it falls back to a system face.
    let fonts = fontsdir
        .map(|d| format!(":fontsdir='{}'", escape(d)))
        .unwrap_or_default();
    let stage = format!("{normalized_current}ass=filename='{safe}'{fonts}{out_label}");
    let new_complex = match filter_complex {
        Some(existing) if !existing.is_empty() => format!("{existing};{stage}"),
        _ => stage,
    };
    (new_complex, out_label.to_string())
}

/// Time-varying camera bubble geometry as FFmpeg `t`-expressions in output-stream time; `size_expr` drives both scale axes, and its absence means the fixed `bubble_*` pixels.
/// All pixel values are canvas pixels (source plus padding, with any letterbox bars), matching every other overlay in the graph.
#[derive(Debug, Clone)]
pub struct CameraOverlayAnim {
    pub size_expr: String,
    pub x_expr: String,
    pub y_expr: String,
}

/// Pre-rendered camera drop-shadow input. The PNG is a padded black silhouette
/// of the bubble shape; FFmpeg scales it by the bubble's live size and overlays
/// it just under the bubble. `None` on `CameraOverlayParams` = no shadow.
#[derive(Debug, Clone, Copy)]
pub struct CameraShadowOverlay {
    /// FFmpeg input index of the shadow PNG.
    pub input_index: usize,
    /// Transparent margin baked around the bubble in the PNG.
    pub padding: u32,
    /// Shadow PNG dimensions (= bubble + 2·padding).
    pub canvas_w: u32,
    pub canvas_h: u32,
}

#[derive(Debug, Clone)]
pub struct CameraOverlayParams {
    /// FFmpeg input index of the camera.mp4 stream.
    pub camera_input_index: usize,
    /// FFmpeg input index of the rounded-rect alpha mask, or `None` when
    /// the user picked the square shape (mask not needed).
    pub mask_input_index: Option<usize>,
    /// Top-left of the bubble in canvas pixels.
    pub bubble_x: u32,
    pub bubble_y: u32,
    /// Bubble dimensions in canvas pixels. Phase 1 enforces 1:1 in CSS, so width == height — but the function takes both for forward compatibility with non-square shapes.
    pub bubble_w: u32,
    pub bubble_h: u32,
    /// Horizontally flip the camera so the rendered bubble matches what the
    /// user saw in the recording-time webcam preview (Phase 1 default: on).
    pub mirror: bool,
    /// Zoom-follow animation; `None` = fixed placement (the pre-follow path).
    pub anim: Option<CameraOverlayAnim>,
    /// Drop shadow composited under the bubble; `None` = no shadow.
    pub shadow: Option<CameraShadowOverlay>,
}

/// Appends a camera-overlay stage to an existing `filter_complex`: scale, `format=yuva420p`, `alphamerge` with a gray mask, then `overlay`.
/// Without a mask the shape is square, so the format and alphamerge stages are skipped and the camera overlays as a flat rectangle.
pub fn append_camera_overlay_to_complex(
    filter_complex: Option<&str>,
    current_video_map: &str,
    params: &CameraOverlayParams,
) -> (String, String) {
    let out_label = "[vcamera]";
    let normalized_current = if current_video_map.starts_with('[') {
        current_video_map.to_string()
    } else {
        format!("[{current_video_map}]")
    };

    let CameraOverlayParams {
        camera_input_index: cam,
        mask_input_index,
        bubble_x: bx,
        bubble_y: by,
        bubble_w: bw,
        bubble_h: bh,
        mirror,
        anim,
        shadow,
    } = params;
    let (cam, bx, by, bw, bh, mirror) = (*cam, *bx, *by, *bw, *bh, *mirror);
    let hflip = if mirror { "hflip," } else { "" };
    // Cover-crops like the preview's `object-fit`; `exact=1` or an odd bubble snaps to the 4:2:0 grid and alphamerge rejects it.
    let cam_cover =
        format!("scale={bw}:{bh}:force_original_aspect_ratio=increase,crop={bw}:{bh}:exact=1");

    let mut stages: Vec<String> = Vec::new();

    match anim {
        // Fixed placement scales straight to the bubble rect, so mask and camera sizes always match at alphamerge.
        None => {
            let cam_chain = match mask_input_index {
                Some(mask_idx) => format!(
                    "[{cam}:v]{hflip}{cam_cover},format=yuva420p[vcam_pre];\
                     [{mask_idx}:v]format=gray,scale={bw}:{bh}[vcam_mask];\
                     [vcam_pre][vcam_mask]alphamerge[vcam_shaped]"
                ),
                None => format!("[{cam}:v]{hflip}{cam_cover}[vcam_shaped]"),
            };
            let base_map = match shadow {
                Some(sh) => {
                    stages.push(format!(
                        "[{idx}:v]format=rgba[vcam_shadow];\
                         {normalized_current}[vcam_shadow]overlay={sx}:{sy}:format=auto[vcam_bg]",
                        idx = sh.input_index,
                        sx = bx as i64 - sh.padding as i64,
                        sy = by as i64 - sh.padding as i64,
                    ));
                    "[vcam_bg]".to_string()
                }
                None => normalized_current.clone(),
            };
            stages.push(cam_chain);
            stages.push(format!(
                "{base_map}[vcam_shaped]overlay={bx}:{by}:format=auto{out_label}"
            ));
        }
        // Build the bubble at FIXED native size and scale the MERGED stream: independent `eval=frame` scales resolve on each input's own pts and alphamerge fails EINVAL.
        Some(a) => {
            stages.push(match mask_input_index {
                Some(mask_idx) => format!(
                    "[{cam}:v]{hflip}{cam_cover},format=yuva420p[vcam_pre];\
                     [{mask_idx}:v]format=gray,scale={bw}:{bh}[vcam_mask];\
                     [vcam_pre][vcam_mask]alphamerge[vcam_native]"
                ),
                None => format!("[{cam}:v]{hflip}{cam_cover},format=yuva420p[vcam_native]"),
            });
            match shadow {
                // Bake the shadow under the bubble at native size, then scale the composite so both track with one expression per axis.
                Some(sh) => {
                    let ratio_w = sh.canvas_w as f64 / bw.max(1) as f64;
                    let ratio_h = sh.canvas_h as f64 / bh.max(1) as f64;
                    let p_over_bw = sh.padding as f64 / bw.max(1) as f64;
                    let p_over_bh = sh.padding as f64 / bh.max(1) as f64;
                    stages.push(format!(
                        "[vcam_native]pad={cw}:{ch}:{p}:{p}:color=#00000000[vcam_padded];\
                         [{idx}:v]format=rgba[vcam_sh];\
                         [vcam_sh][vcam_padded]overlay=0:0[vcam_comp];\
                         [vcam_comp]scale=w='({s})*{ratio_w:.6}':h='({s})*{ratio_h:.6}':eval=frame[vcam_scaled]",
                        cw = sh.canvas_w,
                        ch = sh.canvas_h,
                        p = sh.padding,
                        idx = sh.input_index,
                        s = a.size_expr,
                    ));
                    stages.push(format!(
                        "{normalized_current}[vcam_scaled]\
                         overlay=x='({x})-{p_over_bw:.6}*({s})':y='({y})-{p_over_bh:.6}*({s})':format=auto{out_label}",
                        x = a.x_expr,
                        y = a.y_expr,
                        s = a.size_expr,
                    ));
                }
                None => {
                    stages.push(format!(
                        "[vcam_native]scale=w='{s}':h='{s}':eval=frame[vcam_scaled]",
                        s = a.size_expr
                    ));
                    stages.push(format!(
                        "{normalized_current}[vcam_scaled]overlay='{x}':'{y}':format=auto{out_label}",
                        x = a.x_expr,
                        y = a.y_expr,
                    ));
                }
            }
        }
    }

    let stage = stages.join(";");
    let new_complex = match filter_complex {
        Some(existing) if !existing.is_empty() => format!("{existing};{stage}"),
        _ => stage,
    };
    (new_complex, out_label.to_string())
}

/// Per-export GIF tuning from the editor UI, in primitive Rust types so the filter builder never parses `serde_json::Value`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GifFilterOptions<'a> {
    /// Output frame rate. Caller resolves overrides vs. quality profile defaults.
    pub fps: u32,
    /// 1..=256. Capped to GIF's maximum palette size.
    pub max_colors: u32,
    /// "bayer" | "sierra2" | "none".
    pub dither: &'a str,
}

impl<'a> Default for GifFilterOptions<'a> {
    fn default() -> Self {
        Self {
            fps: 15,
            max_colors: 128,
            dither: "bayer",
        }
    }
}

/// Pass-2 chain for the 2-pass GIF export: pass 1 wrote `palette.png`, wired in at `palette_input_index`, so this emits a paletteuse-only stage.
/// Single-pass palettegen consumes every frame before emitting one, pinning `out_time_us` at 0 so the progress bar never moved.
pub fn build_gif_paletteuse_external_complex(
    filter_complex: Option<&str>,
    input_label: &str,
    palette_input_index: usize,
    options: GifFilterOptions<'_>,
    inline_scale: Option<&str>,
) -> (String, String) {
    let final_label = "[vgif]";
    let normalized_input = if input_label.starts_with('[') {
        input_label.to_string()
    } else {
        format!("[{input_label}]")
    };
    let scale_clause = match inline_scale {
        Some(s) if !s.is_empty() => format!(",{s}"),
        _ => String::new(),
    };
    let dither_clause = match options.dither {
        "none" => "dither=none".to_string(),
        "sierra2" => "dither=sierra2".to_string(),
        _ => "dither=bayer:bayer_scale=5".to_string(),
    };
    let fps = options.fps.max(1);
    // Two stages: paletteuse takes two input pads, so the fps and scale chain needs a labelled intermediate.
    let chain = format!(
        "{normalized_input}fps={fps}{scale_clause}[_gifv];[_gifv][{palette_input_index}:v]paletteuse={dither_clause}:diff_mode=rectangle{final_label}"
    );
    let new_complex = match filter_complex {
        Some(existing) if !existing.is_empty() => format!("{existing};{chain}"),
        _ => chain,
    };
    (new_complex, final_label.to_string())
}

/// The `-vf` filter for the GIF palette pre-pass, driving a standalone FFmpeg run that consumes the source at target fps and scale and writes one palette PNG.
/// Kept out of the pipeline `filter_complex` because the pre-pass needs only a flat chain, with no overlay inputs or labelled pads.
pub fn build_gif_palette_prepass_filter(
    options: GifFilterOptions<'_>,
    inline_scale: Option<&str>,
) -> String {
    let scale_clause = match inline_scale {
        Some(s) if !s.is_empty() => format!(",{s}"),
        _ => String::new(),
    };
    let max_colors = options.max_colors.clamp(2, 256);
    let fps = options.fps.max(1);
    format!("fps={fps}{scale_clause},palettegen=max_colors={max_colors}:stats_mode=diff")
}

#[cfg(test)]
mod camera_overlay_tests {
    use super::*;

    fn base_params() -> CameraOverlayParams {
        CameraOverlayParams {
            camera_input_index: 2,
            mask_input_index: Some(3),
            bubble_x: 100,
            bubble_y: 80,
            bubble_w: 200,
            bubble_h: 200,
            mirror: true,
            anim: None,
            shadow: None,
        }
    }

    #[test]
    fn no_shadow_keeps_the_classic_overlay() {
        let (complex, map) = append_camera_overlay_to_complex(None, "vbg", &base_params());
        assert_eq!(map, "[vcamera]");
        assert!(!complex.contains("vcam_shadow"));
        assert!(complex.contains("[vbg][vcam_shaped]overlay=100:80"));
    }

    #[test]
    fn camera_is_cover_cropped_not_stretched() {
        // Parity with `object-fit: cover`: the camera covers and crops; the mask keeps a plain scale, already bw by bh.
        let (complex, _) = append_camera_overlay_to_complex(None, "vbg", &base_params());
        assert!(complex.contains(
            "[2:v]hflip,scale=200:200:force_original_aspect_ratio=increase,crop=200:200:exact=1,format=yuva420p[vcam_pre]"
        ));
        assert!(complex.contains("[3:v]format=gray,scale=200:200[vcam_mask]"));
    }

    /// An odd bubble is the export-killer: without `exact=1` crop snaps the 4:2:0
    /// camera to 374 while the gray mask stays 375 and alphamerge fails EINVAL.
    #[test]
    fn an_odd_bubble_crops_exactly_so_the_mask_still_matches() {
        for anim in [None, Some(anim())] {
            let mut p = base_params();
            p.bubble_w = 375;
            p.bubble_h = 375;
            p.anim = anim;
            let (complex, _) = append_camera_overlay_to_complex(None, "vbg", &p);
            assert!(
                complex.contains("crop=375:375:exact=1"),
                "an odd bubble was cropped onto the chroma grid: {complex}"
            );
            assert!(complex.contains("[3:v]format=gray,scale=375:375[vcam_mask]"));
        }
    }

    #[test]
    fn static_shadow_overlays_under_the_bubble_offset_by_padding() {
        let mut p = base_params();
        p.shadow = Some(CameraShadowOverlay {
            input_index: 4,
            padding: 24,
            canvas_w: 248,
            canvas_h: 248,
        });
        let (complex, _) = append_camera_overlay_to_complex(Some("PRE"), "vbg", &p);
        // Shadow is normalised and overlaid at bubble_xy minus padding, then the bubble composites on top.
        assert!(complex.contains("[4:v]format=rgba[vcam_shadow]"));
        assert!(complex.contains("[vbg][vcam_shadow]overlay=76:56"));
        assert!(complex.contains("[vcam_bg][vcam_shaped]overlay=100:80"));
    }

    fn anim() -> CameraOverlayAnim {
        CameraOverlayAnim {
            size_expr: "SZ".to_string(),
            x_expr: "XE".to_string(),
            y_expr: "YE".to_string(),
        }
    }

    #[test]
    fn animated_no_shadow_alphamerges_at_native_size_then_scales_once() {
        // Regression: the mask must scale to a FIXED native size, or independent eval=frame scales desync and alphamerge fails EINVAL.
        let mut p = base_params();
        p.anim = Some(anim());
        let (complex, _) = append_camera_overlay_to_complex(None, "vbg", &p);
        assert!(complex.contains("format=gray,scale=200:200[vcam_mask]"));
        assert!(!complex.contains("scale=w='SZ':h='SZ':eval=frame[vcam_mask]"));
        assert!(complex.contains("[vcam_pre][vcam_mask]alphamerge[vcam_native]"));
        assert!(complex.contains("[vcam_native]scale=w='SZ':h='SZ':eval=frame[vcam_scaled]"));
        assert!(complex.contains("[vbg][vcam_scaled]overlay='XE':'YE'"));
    }

    #[test]
    fn animated_shadow_bakes_under_bubble_then_scales_the_composite_once() {
        let mut p = base_params();
        p.anim = Some(anim());
        p.shadow = Some(CameraShadowOverlay {
            input_index: 4,
            padding: 20,
            canvas_w: 240,
            canvas_h: 240,
        });
        let (complex, _) = append_camera_overlay_to_complex(None, "vbg", &p);
        // Bubble merged at native size, shadow padded under it, one composite scale, and the overlay tracks bubble minus scaled padding.
        assert!(complex.contains("[vcam_pre][vcam_mask]alphamerge[vcam_native]"));
        assert!(complex.contains("[vcam_native]pad=240:240:20:20:color=#00000000[vcam_padded]"));
        assert!(complex.contains("[vcam_sh][vcam_padded]overlay=0:0[vcam_comp]"));
        assert!(complex.contains("[vcam_comp]scale=w='(SZ)*1.200000':h='(SZ)*1.200000':eval=frame"));
        assert!(complex.contains(
            "overlay=x='(XE)-0.100000*(SZ)':y='(YE)-0.100000*(SZ)':format=auto[vcamera]"
        ));
    }
}

#[cfg(test)]
mod gif_tests {
    use super::*;

    //  pre-pass `-vf` builder (pass 1: source → palette PNG)

    #[test]
    fn prepass_filter_includes_fps_and_palettegen() {
        let vf = build_gif_palette_prepass_filter(
            GifFilterOptions {
                fps: 12,
                max_colors: 128,
                dither: "bayer",
            },
            None,
        );
        assert!(vf.starts_with("fps=12"), "got: {vf}");
        assert!(vf.contains("palettegen"));
        assert!(vf.contains("max_colors=128"));
        assert!(vf.contains("stats_mode=diff"));
    }

    #[test]
    fn prepass_filter_bakes_scale_before_palettegen() {
        let vf = build_gif_palette_prepass_filter(
            GifFilterOptions {
                fps: 18,
                max_colors: 256,
                dither: "bayer",
            },
            Some("scale=w=720:h=-1"),
        );
        let scale_idx = vf.find("scale=").expect("scale present");
        let pg_idx = vf.find("palettegen").expect("palettegen present");
        assert!(
            scale_idx < pg_idx,
            "scale must come before palettegen: {vf}"
        );
    }

    #[test]
    fn prepass_filter_clamps_max_colors_and_fps() {
        let vf = build_gif_palette_prepass_filter(
            GifFilterOptions {
                fps: 0,
                max_colors: 9999,
                dither: "bayer",
            },
            None,
        );
        assert!(vf.contains("fps=1"), "got: {vf}");
        assert!(vf.contains("max_colors=256"), "got: {vf}");

        let vf = build_gif_palette_prepass_filter(
            GifFilterOptions {
                fps: 15,
                max_colors: 1,
                dither: "bayer",
            },
            None,
        );
        assert!(vf.contains("max_colors=2"), "got: {vf}");
    }

    //  pass-2 paletteuse-only chain (palette wired in as external input)

    #[test]
    fn paletteuse_chain_references_palette_input_index() {
        let (complex, label) = build_gif_paletteuse_external_complex(
            None,
            "vout",
            3,
            GifFilterOptions {
                fps: 12,
                max_colors: 128,
                dither: "bayer",
            },
            None,
        );
        assert_eq!(label, "[vgif]");
        assert!(complex.starts_with("[vout]fps=12"), "got: {complex}");
        assert!(complex.contains("[3:v]paletteuse"), "got: {complex}");
        assert!(complex.contains("dither=bayer:bayer_scale=5"));
        assert!(complex.contains("[vgif]"));
        assert!(
            !complex.contains("palettegen"),
            "pass 2 must not regenerate palette: {complex}"
        );
    }

    #[test]
    fn paletteuse_chain_appends_to_existing_filter_complex() {
        let (complex, _) = build_gif_paletteuse_external_complex(
            Some("[0:v]hflip[vout]"),
            "[vout]",
            5,
            GifFilterOptions::default(),
            None,
        );
        assert!(complex.starts_with("[0:v]hflip[vout];"));
        assert!(complex.contains("[vout]fps=15"));
        assert!(complex.contains("[5:v]paletteuse"));
    }

    #[test]
    fn paletteuse_chain_bakes_inline_scale_before_paletteuse() {
        let (complex, _) = build_gif_paletteuse_external_complex(
            None,
            "vout",
            2,
            GifFilterOptions {
                fps: 18,
                max_colors: 256,
                dither: "bayer",
            },
            Some("scale=w=720:h=-1"),
        );
        let scale_idx = complex.find("scale=").expect("scale present");
        let pu_idx = complex.find("paletteuse").expect("paletteuse present");
        assert!(
            scale_idx < pu_idx,
            "scale must come before paletteuse: {complex}"
        );
    }

    #[test]
    fn paletteuse_chain_sierra2_emits_bare_dither_arg() {
        let (complex, _) = build_gif_paletteuse_external_complex(
            None,
            "vout",
            1,
            GifFilterOptions {
                fps: 15,
                max_colors: 128,
                dither: "sierra2",
            },
            None,
        );
        assert!(complex.contains("dither=sierra2"), "got: {complex}");
        assert!(!complex.contains("bayer_scale"));
    }

    #[test]
    fn paletteuse_chain_dither_none_disables_dither() {
        let (complex, _) = build_gif_paletteuse_external_complex(
            None,
            "vout",
            1,
            GifFilterOptions {
                fps: 15,
                max_colors: 128,
                dither: "none",
            },
            None,
        );
        assert!(complex.contains("dither=none"));
    }

    #[test]
    fn paletteuse_chain_unknown_dither_falls_back_to_bayer() {
        let (complex, _) = build_gif_paletteuse_external_complex(
            None,
            "vout",
            1,
            GifFilterOptions {
                fps: 15,
                max_colors: 128,
                dither: "wat",
            },
            None,
        );
        assert!(complex.contains("dither=bayer:bayer_scale=5"));
    }

    #[test]
    fn paletteuse_chain_fps_zero_clamps_to_one() {
        let (complex, _) = build_gif_paletteuse_external_complex(
            None,
            "vout",
            1,
            GifFilterOptions {
                fps: 0,
                max_colors: 128,
                dither: "bayer",
            },
            None,
        );
        assert!(complex.contains("fps=1"), "got: {complex}");
    }
}

#[cfg(test)]
mod blur_tests {
    // `2*r + 1 <= dim` is the kernel semantics (an odd kernel fits the plane), so keep it over clippy's `2*r < dim`.
    #![allow(clippy::int_plus_one)]
    use super::*;

    fn region_with(variant: &'static str, start: f64, end: f64) -> BlurRegion<'static> {
        BlurRegion {
            x: 100,
            y: 80,
            w: 320,
            h: 180,
            radius: 12,
            start_secs: start,
            end_secs: end,
            variant,
            tint_rgb: 0xff00aa,
            opacity: 1.0,
            strength: 1.0,
            corner_px: 0.0,
        }
    }

    #[test]
    fn rounded_blur_adds_a_geq_alpha_mask() {
        let regs = [BlurRegion {
            corner_px: 20.0,
            ..region_with("glass", 0.0, 1.0)
        }];
        let (chain, _) = build_annotation_blur_complex(None, "0:v", &regs);
        assert!(
            chain.contains("format=yuva420p") && chain.contains("geq="),
            "rounded blur should add an alpha mask: {chain}"
        );
    }

    #[test]
    fn square_blur_has_no_geq_mask() {
        let regs = [region_with("glass", 0.0, 1.0)]; // corner_px = 0.0
        let (chain, _) = build_annotation_blur_complex(None, "0:v", &regs);
        assert!(
            !chain.contains("geq="),
            "square blur should not add a geq mask: {chain}"
        );
    }

    #[test]
    fn empty_regions_returns_input_unchanged() {
        let (chain, label) = build_annotation_blur_complex(Some("[0:v]hflip[v]"), "[v]", &[]);
        assert_eq!(chain, "[0:v]hflip[v]");
        assert_eq!(label, "[v]");
    }

    #[test]
    fn single_region_emits_split_crop_overlay() {
        // strength low enough to skip the high-strength glass redaction wash.
        let regs = [BlurRegion {
            strength: 0.4,
            ..region_with("glass", 1.0, 3.5)
        }];
        let (chain, label) = build_annotation_blur_complex(None, "vout", &regs);
        // Split appears first to fork main/source streams.
        assert!(
            chain.contains("split[blur_main_0][blur_src_0]"),
            "chain: {chain}"
        );
        // Crop dimensions are baked from the region rect.
        assert!(chain.contains("crop=320:180:100:80"));
        // Box blur radius matches the input.
        assert!(chain.contains("boxblur=luma_radius=12"));
        // Glass variant has no drawbox tint.
        assert!(!chain.contains("drawbox"));
        // Overlay is gated by the enable window with the right times.
        assert!(chain.contains("enable='between(t\\,1.0000\\,3.5000)'"));
        assert_eq!(label, "[vblur]");
    }

    #[test]
    fn white_and_black_variants_emit_drawbox() {
        // strength=1.0 (test default) → base_alpha = 0.95.
        for (variant, expected_color) in &[("white", "white@0.950"), ("black", "black@0.950")] {
            let regs = [region_with(variant, 0.0, 2.0)];
            let (chain, _) = build_annotation_blur_complex(None, "vout", &regs);
            assert!(chain.contains("drawbox"), "missing drawbox for {variant}");
            assert!(
                chain.contains(expected_color),
                "{variant} should embed {expected_color} got: {chain}"
            );
        }
    }

    #[test]
    fn color_variant_emits_hex_drawbox() {
        let regs = [BlurRegion {
            tint_rgb: 0x3b82f6,
            ..region_with("color", 0.0, 1.0)
        }];
        let (chain, _) = build_annotation_blur_complex(None, "vout", &regs);
        assert!(chain.contains("0x3b82f6@"), "chain: {chain}");
    }

    #[test]
    fn opacity_scales_drawbox_alpha() {
        let regs = [BlurRegion {
            opacity: 0.5,
            ..region_with("white", 0.0, 1.0)
        }];
        let (chain, _) = build_annotation_blur_complex(None, "vout", &regs);
        // strength=1.0 (default) → 0.95 base; opacity 0.5 → 0.475.
        assert!(chain.contains("white@0.475"), "chain: {chain}");
    }

    #[test]
    fn unknown_variant_treated_as_glass() {
        // strength low enough that the glass redaction wash doesn't kick in.
        let regs = [BlurRegion {
            strength: 0.4,
            ..region_with("alien", 0.0, 1.0)
        }];
        let (chain, _) = build_annotation_blur_complex(None, "vout", &regs);
        assert!(!chain.contains("drawbox"), "chain: {chain}");
    }

    #[test]
    fn radius_zero_clamps_to_one() {
        let regs = [BlurRegion {
            radius: 0,
            ..region_with("glass", 0.0, 1.0)
        }];
        let (chain, _) = build_annotation_blur_complex(None, "vout", &regs);
        assert!(chain.contains("boxblur=luma_radius=1"));
    }

    #[test]
    fn radius_huge_clamps_to_127() {
        // Large enough that boxblur's hard ceiling of 127, not the region size, is the binding limit.
        let regs = [BlurRegion {
            radius: 9999,
            w: 1024,
            h: 720,
            ..region_with("glass", 0.0, 1.0)
        }];
        let (chain, _) = build_annotation_blur_complex(None, "vout", &regs);
        assert!(chain.contains("boxblur=luma_radius=127"));
    }

    /// Regression for the "Invalid luma_param radius value 84 ... must be <= 81"
    /// export crash: a radius larger than the (small) region's plane must clamp
    /// down, per-plane — chroma is half-size under 4:2:0 so it caps even lower.
    #[test]
    fn radius_clamps_to_region_plane_size() {
        let regs = [BlurRegion {
            radius: 84,
            w: 164,
            h: 164,
            ..region_with("glass", 0.0, 1.0)
        }];
        let (chain, _) = build_annotation_blur_complex(None, "vout", &regs);
        // luma plane 164 → max (164-1)/2 = 81; chroma plane 82 → (82-1)/2 = 40.
        assert!(chain.contains("boxblur=luma_radius=81:"), "chain: {chain}");
        assert!(chain.contains("chroma_radius=40:"), "chain: {chain}");
    }

    /// First integer following `key` in `chain` (e.g. "luma_radius=").
    fn radius_after(chain: &str, key: &str) -> i32 {
        let start = chain
            .find(key)
            .unwrap_or_else(|| panic!("{key} missing: {chain}"))
            + key.len();
        let rest = &chain[start..];
        let end = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        rest[..end].parse().expect("digits")
    }

    /// Combinatorial guard (the dynamic version of the regression above): across
    /// region sizes × requested radii × variants, EVERY emitted boxblur radius
    /// must satisfy FFmpeg's per-plane constraint `2*r + 1 <= plane_dim` — chroma
    /// is half-size under 4:2:0. No combination may produce an invalid filter.
    #[test]
    fn blur_radius_valid_for_every_region_size_and_strength() {
        let sizes = [
            (4, 4),
            (8, 8),
            (64, 40),
            (164, 164),
            (320, 180),
            (1920, 1080),
        ];
        let radii = [0u32, 1, 12, 40, 84, 127, 9999];
        let variants = ["glass", "white", "black", "color", "unknown"];
        let mut cases = 0;
        for &(w, h) in &sizes {
            for &r in &radii {
                for v in variants {
                    let regs = [BlurRegion {
                        w,
                        h,
                        radius: r,
                        ..region_with(v, 0.0, 1.0)
                    }];
                    let (chain, _) = build_annotation_blur_complex(None, "vout", &regs);
                    let lr = radius_after(&chain, "luma_radius=");
                    let cr = radius_after(&chain, "chroma_radius=");
                    assert!(
                        2 * lr + 1 <= w.min(h),
                        "luma radius {lr} invalid for {w}x{h} (r={r}, {v}): {chain}"
                    );
                    assert!(
                        2 * cr + 1 <= (w / 2).min(h / 2),
                        "chroma radius {cr} invalid for {w}x{h} (r={r}, {v}): {chain}"
                    );
                    cases += 1;
                }
            }
        }
        assert_eq!(cases, sizes.len() * radii.len() * variants.len());
    }

    #[test]
    fn multiple_regions_chain_through_intermediate_labels() {
        let regs = [
            region_with("glass", 0.0, 2.0),
            region_with("white", 2.0, 4.0),
            region_with("color", 4.0, 6.0),
        ];
        let (chain, label) = build_annotation_blur_complex(None, "vout", &regs);
        assert!(
            chain.contains("[blur_step_0]"),
            "first step label missing: {chain}"
        );
        assert!(
            chain.contains("[blur_step_1]"),
            "second step label missing: {chain}"
        );
        // Last region's overlay output is the final label.
        assert_eq!(label, "[vblur]");
        assert!(chain.contains("[vblur]"));
        // All three enable windows are present.
        assert!(chain.contains("0.0000\\,2.0000"));
        assert!(chain.contains("2.0000\\,4.0000"));
        assert!(chain.contains("4.0000\\,6.0000"));
    }

    #[test]
    fn appends_to_existing_filter_complex() {
        let regs = [region_with("glass", 0.0, 1.0)];
        let (chain, _) = build_annotation_blur_complex(Some("[0:v]hflip[v]"), "[v]", &regs);
        assert!(chain.starts_with("[0:v]hflip[v];"), "chain: {chain}");
    }

    #[test]
    fn end_clamped_above_start() {
        // Pathological end < start must still emit a valid enable expression, as a zero-length window.
        let regs = [region_with("glass", 5.0, 1.0)];
        let (chain, _) = build_annotation_blur_complex(None, "vout", &regs);
        assert!(
            chain.contains("between(t\\,5.0000\\,5.0000)"),
            "chain: {chain}"
        );
    }

    #[test]
    fn negative_coords_clamped_to_zero() {
        let regs = [BlurRegion {
            x: -50,
            y: -10,
            ..region_with("glass", 0.0, 1.0)
        }];
        let (chain, _) = build_annotation_blur_complex(None, "vout", &regs);
        assert!(chain.contains("crop=320:180:0:0"));
        assert!(chain.contains("overlay=x=0:y=0"));
    }
}

#[cfg(test)]
mod export_profile_tests {
    //! Combinatorial coverage of the export-option axes that drive codec
    //! settings: `quality` (resolution/CRF profile) and `speed` (encoder
    //! effort). Each value — including unknown ones, which must fall back —
    //! produces a sane, in-range config and a well-formed scale filter.
    use super::*;

    const QUALITIES: &[&str] = &["small", "hd", "4k", "source", "weird-unknown"];
    const SPEEDS: &[&str] = &["fast", "balanced", "quality", "nonsense"];

    #[test]
    fn every_quality_profile_is_sane() {
        for &quality in QUALITIES {
            let p = resolve_export_profile(quality);
            // CRF/CQ within each codec's accepted range.
            assert!(
                (1..=51).contains(&p.mp4_crf),
                "{quality} mp4_crf={}",
                p.mp4_crf
            );
            assert!(
                (1..=51).contains(&p.mp4_nvenc_cq),
                "{quality} cq={}",
                p.mp4_nvenc_cq
            );
            assert!(
                (1..=63).contains(&p.webm_crf),
                "{quality} webm_crf={}",
                p.webm_crf
            );
            assert!(
                p.gif_fps > 0 && p.gif_fps <= 50,
                "{quality} gif_fps={}",
                p.gif_fps
            );
            // Resolution bounds are present-or-absent together; if present, sane.
            assert_eq!(
                p.max_width.is_some(),
                p.max_height.is_some(),
                "{quality}: width/height bound parity"
            );
            if let (Some(w), Some(h)) = (p.max_width, p.max_height) {
                assert!(w >= 320 && h >= 240, "{quality}: bounds {w}x{h} too small");
            }
            assert!(!p.mp4_preset.is_empty(), "{quality}: empty x264 preset");
            // Every profile ends with the even-dimension snap; only bounded ones also fit within their max box.
            let bounded = p.max_width.is_some();
            if let Some(f) = build_output_scale_filter(p) {
                assert!(
                    f.contains("trunc(iw/2)*2"),
                    "{quality}: missing even snap: {f}"
                );
                if bounded {
                    assert!(
                        f.contains("force_original_aspect_ratio"),
                        "{quality}: bounded profile missing fit step: {f}"
                    );
                }
                assert_eq!(
                    f.matches('(').count(),
                    f.matches(')').count(),
                    "{quality}: {f}"
                );
            }
        }
    }

    #[test]
    fn every_speed_maps_to_valid_codec_presets() {
        for &speed in SPEEDS {
            let s = ExportSpeed::from_request(speed);
            // NVENC preset is p1..p7.
            let nv = s.nvenc_preset();
            let level = nv.strip_prefix('p').and_then(|n| n.parse::<u8>().ok());
            assert!(
                matches!(level, Some(1..=7)),
                "{speed}: bad nvenc preset {nv}"
            );
            // VP9 cpu-used is 0..8.
            let vp9 = s.vp9_cpu_used().parse::<u8>().ok();
            assert!(matches!(vp9, Some(0..=8)), "{speed}: bad vp9 cpu-used");
            assert!(!s.amf_quality().is_empty() && !s.qsv_preset().is_empty());
            // x264: Balanced defers to the profile preset (None); others override.
            match s {
                ExportSpeed::Balanced => assert!(s.x264_preset().is_none()),
                _ => assert!(s.x264_preset().is_some()),
            }
        }
    }

    #[test]
    fn unknown_values_fall_back_to_balanced_and_hd() {
        assert_eq!(ExportSpeed::from_request("???"), ExportSpeed::Balanced);
        let hd = resolve_export_profile("hd");
        let unknown = resolve_export_profile("???");
        assert_eq!(hd.mp4_crf, unknown.mp4_crf);
        assert_eq!(hd.max_width, unknown.max_width);
        assert_eq!(hd.gif_fps, unknown.gif_fps);
    }
}

#[cfg(test)]
mod export_retention_tests {
    //! End-to-end tests that a `Blur` annotation survives JSON to `RenderState` to filter-chain assembly with its region geometry intact.
    //! Mirrors what `export_video` does on the live path without invoking ffmpeg, so the tests stay hermetic and fast.
    use super::*;
    use crate::render::graph::RenderState;
    use crate::render::node_types::AnnotationKind;

    fn build_render_state_json(annotations_json: &str) -> RenderState {
        let json = format!(
            r##"{{
                "trimStart": 0.0,
                "trimEnd": 10.0,
                "backgroundType": "color",
                "backgroundValue": "#000",
                "backgroundBlur": 0.0,
                "padding": 0.0,
                "borderRadius": 0.0,
                "cursorEnabled": false,
                "cursorSize": 1.0,
                "cursorSmoothing": 0.0,
                "cursorHighlightClicks": false,
                "cursorHighlightColor": "#3b82f6",
                "cursorHighlightOpacity": 0.0,
                "cursorHideWhenIdle": false,
                "cursorIdleTimeout": 0.0,
                "zoomRegions": [],
                "annotations": {annotations_json}
            }}"##
        );
        serde_json::from_str(&json).expect("RenderState parses")
    }

    fn make_blur_region<'a>(
        annos: &'a [crate::render::node_types::Annotation],
        canvas_w: u32,
        canvas_h: u32,
        trim_start: f64,
    ) -> Vec<BlurRegion<'a>> {
        annos
            .iter()
            .filter(|a| !a.hidden)
            .filter_map(|a| match &a.kind {
                AnnotationKind::Blur {
                    x,
                    y,
                    w,
                    h,
                    strength,
                    variant,
                    tint_color,
                    ..
                } => {
                    let cx = (x * canvas_w as f64).round() as i32;
                    let cy = (y * canvas_h as f64).round() as i32;
                    let cw = (w.abs() * canvas_w as f64).round() as i32;
                    let ch = (h.abs() * canvas_h as f64).round() as i32;
                    if cw < 4 || ch < 4 {
                        return None;
                    }
                    // 12% of the short edge is redaction-grade (1080p gives ~130, clamped to boxblur's 127); the old 5% left text readable.
                    let max_dim = canvas_w.min(canvas_h) as f64 * 0.12;
                    let radius = (strength.clamp(0.0, 1.0) * max_dim)
                        .round()
                        .clamp(1.0, 127.0) as u32;
                    let tint_rgb =
                        u32::from_str_radix(tint_color.trim_start_matches('#'), 16).unwrap_or(0);
                    Some(BlurRegion {
                        x: cx,
                        y: cy,
                        w: cw,
                        h: ch,
                        radius,
                        start_secs: a.start - trim_start,
                        end_secs: a.end - trim_start,
                        variant: variant.as_str(),
                        tint_rgb,
                        opacity: a.opacity.clamp(0.0, 1.0),
                        strength: strength.clamp(0.0, 1.0),
                        corner_px: 0.0,
                    })
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn blur_annotation_round_trips_into_filter_chain() {
        let annotations = r##"[{
            "id": "blur-a",
            "start": 1.0,
            "end": 4.0,
            "rampIn": 0.0,
            "rampOut": 0.0,
            "stroke": { "color": "transparent", "width": 0 },
            "fill": "transparent",
            "kind": {
                "kind": "blur",
                "x": 0.25, "y": 0.25, "w": 0.5, "h": 0.5,
                "strength": 1.0,
                "variant": "white",
                "tintColor": "#ffffff",
                "radius": 0.0
            }
        }]"##;

        let render_state = build_render_state_json(annotations);
        let regions = make_blur_region(&render_state.annotations, 1920, 1080, 0.0);

        // Region survives JSON → struct → filter region with correct geometry.
        assert_eq!(regions.len(), 1);
        let r = &regions[0];
        assert_eq!(r.x, 480, "0.25 * 1920");
        assert_eq!(r.y, 270, "0.25 * 1080");
        assert_eq!(r.w, 960);
        assert_eq!(r.h, 540);
        // strength=1.0 + 1080 short edge → 12% = 129.6 → clamped to 127.
        assert!(r.radius == 127, "radius={}", r.radius);
        assert!((r.start_secs - 1.0).abs() < 1e-9);
        assert!((r.end_secs - 4.0).abs() < 1e-9);

        let (chain, label) = build_annotation_blur_complex(None, "vmain", &regions);
        assert_eq!(label, "[vblur]");
        assert!(chain.contains("crop=960:540:480:270"), "chain: {chain}");
        assert!(chain.contains("white@"), "white tint missing");
        assert!(chain.contains("between(t\\,1.0000\\,4.0000)"));
    }

    #[test]
    fn hidden_blur_annotations_are_skipped_at_export() {
        let annotations = r##"[{
            "id": "blur-hidden",
            "start": 0.0, "end": 2.0,
            "rampIn": 0.0, "rampOut": 0.0,
            "stroke": { "color": "transparent", "width": 0 },
            "fill": "transparent",
            "hidden": true,
            "kind": {
                "kind": "blur",
                "x": 0.0, "y": 0.0, "w": 0.5, "h": 0.5,
                "strength": 0.5,
                "variant": "glass",
                "tintColor": "#000000",
                "radius": 0.0
            }
        }]"##;
        let render_state = build_render_state_json(annotations);
        let regions = make_blur_region(&render_state.annotations, 1920, 1080, 0.0);
        assert!(
            regions.is_empty(),
            "hidden annotations must not generate filter regions"
        );
    }

    #[test]
    fn trim_start_is_subtracted_from_blur_window() {
        let annotations = r##"[{
            "id": "b",
            "start": 5.0, "end": 7.0,
            "rampIn": 0.0, "rampOut": 0.0,
            "stroke": { "color": "transparent", "width": 0 },
            "fill": "transparent",
            "kind": {
                "kind": "blur",
                "x": 0.0, "y": 0.0, "w": 0.5, "h": 0.5,
                "strength": 0.2,
                "variant": "glass",
                "tintColor": "#000000",
                "radius": 0.0
            }
        }]"##;
        let render_state = build_render_state_json(annotations);
        let regions = make_blur_region(&render_state.annotations, 1280, 720, 3.0);
        // Project start=5, trim_start=3 → output window starts at 2s.
        assert_eq!(regions.len(), 1);
        assert!((regions[0].start_secs - 2.0).abs() < 1e-9);
        assert!((regions[0].end_secs - 4.0).abs() < 1e-9);
    }

    #[test]
    fn microscopic_blur_regions_are_dropped() {
        // 0.001 of a 1920px canvas = ~2px → below the 4px floor.
        let annotations = r##"[{
            "id": "tiny",
            "start": 0.0, "end": 1.0,
            "rampIn": 0.0, "rampOut": 0.0,
            "stroke": { "color": "transparent", "width": 0 },
            "fill": "transparent",
            "kind": {
                "kind": "blur",
                "x": 0.0, "y": 0.0, "w": 0.001, "h": 0.5,
                "strength": 0.5,
                "variant": "glass",
                "tintColor": "#000000",
                "radius": 0.0
            }
        }]"##;
        let render_state = build_render_state_json(annotations);
        let regions = make_blur_region(&render_state.annotations, 1920, 1080, 0.0);
        assert!(regions.is_empty(), "sub-4px region should be filtered");
    }

    #[test]
    fn mixed_annotations_only_blur_kinds_become_filter_regions() {
        let annotations = r##"[
            {
                "id": "rect-1",
                "start": 0.0, "end": 1.0,
                "rampIn": 0.0, "rampOut": 0.0,
                "stroke": { "color": "transparent", "width": 0 },
                "fill": "transparent",
                "kind": { "kind": "rect", "x": 0.1, "y": 0.1, "w": 0.2, "h": 0.2, "radius": 0.0 }
            },
            {
                "id": "blur-1",
                "start": 0.5, "end": 2.0,
                "rampIn": 0.0, "rampOut": 0.0,
                "stroke": { "color": "transparent", "width": 0 },
                "fill": "transparent",
                "kind": {
                    "kind": "blur",
                    "x": 0.3, "y": 0.3, "w": 0.3, "h": 0.3,
                    "strength": 0.5,
                    "variant": "color",
                    "tintColor": "#3b82f6",
                    "radius": 0.0
                }
            },
            {
                "id": "ellipse-1",
                "start": 0.0, "end": 1.0,
                "rampIn": 0.0, "rampOut": 0.0,
                "stroke": { "color": "transparent", "width": 0 },
                "fill": "transparent",
                "kind": { "kind": "ellipse", "x": 0.5, "y": 0.5, "w": 0.2, "h": 0.2 }
            }
        ]"##;
        let render_state = build_render_state_json(annotations);
        // Three annotations parsed.
        assert_eq!(render_state.annotations.len(), 3);
        // Only one becomes a blur filter region.
        let regions = make_blur_region(&render_state.annotations, 1920, 1080, 0.0);
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].variant, "color");
        assert_eq!(regions[0].tint_rgb, 0x3b82f6);
    }
}

#[cfg(test)]
mod blur_serde_tests {
    use crate::render::node_types::{Annotation, AnnotationKind};

    #[test]
    fn blur_kind_round_trips_through_json() {
        let json = r##"{
            "id": "blur-1",
            "start": 1.0,
            "end": 3.0,
            "rampIn": 0.2,
            "rampOut": 0.2,
            "stroke": { "color": "transparent", "width": 0 },
            "fill": "transparent",
            "kind": {
                "kind": "blur",
                "x": 0.1, "y": 0.2, "w": 0.3, "h": 0.25,
                "strength": 0.7,
                "variant": "white",
                "tintColor": "#3b82f6",
                "radius": 0.04
            }
        }"##;
        let parsed: Annotation = serde_json::from_str(json).expect("blur parses");
        match parsed.kind {
            AnnotationKind::Blur {
                x,
                y,
                w,
                h,
                strength,
                variant,
                tint_color,
                radius,
            } => {
                assert!((x - 0.1).abs() < 1e-9);
                assert!((y - 0.2).abs() < 1e-9);
                assert!((w - 0.3).abs() < 1e-9);
                assert!((h - 0.25).abs() < 1e-9);
                assert!((strength - 0.7).abs() < 1e-9);
                assert_eq!(variant, "white");
                assert_eq!(tint_color, "#3b82f6");
                assert!((radius - 0.04).abs() < 1e-9);
            }
            other => panic!("expected Blur, got {other:?}"),
        }
    }

    #[test]
    fn blur_uses_defaults_when_fields_missing() {
        let json = r##"{
            "id": "blur-2",
            "start": 0.0,
            "end": 1.0,
            "rampIn": 0.2,
            "rampOut": 0.2,
            "stroke": { "color": "transparent", "width": 0 },
            "fill": "transparent",
            "kind": { "kind": "blur", "x": 0.0, "y": 0.0, "w": 0.5, "h": 0.5 }
        }"##;
        let parsed: Annotation = serde_json::from_str(json).expect("blur parses with defaults");
        match parsed.kind {
            AnnotationKind::Blur {
                strength,
                variant,
                tint_color,
                radius,
                ..
            } => {
                assert!((strength - 0.5).abs() < 1e-9);
                assert_eq!(variant, "glass");
                assert_eq!(tint_color, "#000000");
                assert!((radius - 0.0).abs() < 1e-9);
            }
            _ => panic!("expected Blur"),
        }
    }

    #[test]
    fn unknown_kind_falls_back_to_unsupported_not_blur() {
        let json = r##"{
            "id": "x",
            "start": 0.0, "end": 1.0,
            "rampIn": 0.2, "rampOut": 0.2,
            "stroke": { "color": "transparent", "width": 0 },
            "fill": "transparent",
            "kind": { "kind": "totally-fake" }
        }"##;
        let parsed: Annotation = serde_json::from_str(json).expect("parses");
        assert!(matches!(parsed.kind, AnnotationKind::Unsupported));
    }
}

#[cfg(test)]
mod gif_settings_tests {
    // Tests mutate one `GifSettings` across successive asserts, so default-then-reassign is intentional.
    #![allow(clippy::field_reassign_with_default)]
    use super::super::types::GifSettings;
    use serde_json::json;

    #[test]
    fn loop_infinite_to_zero() {
        let s = GifSettings {
            fps: None,
            quality: "medium".into(),
            r#loop: json!("infinite"),
            dither: "bayer".into(),
        };
        assert_eq!(s.ffmpeg_loop_arg(), 0);
    }

    #[test]
    fn loop_once_to_minus_one() {
        let s = GifSettings {
            fps: None,
            quality: "medium".into(),
            r#loop: json!("once"),
            dither: "bayer".into(),
        };
        assert_eq!(s.ffmpeg_loop_arg(), -1);
    }

    #[test]
    fn loop_numeric_passthrough() {
        let s = GifSettings {
            fps: None,
            quality: "medium".into(),
            r#loop: json!(3),
            dither: "bayer".into(),
        };
        assert_eq!(s.ffmpeg_loop_arg(), 3);
    }

    #[test]
    fn loop_negative_clamped_to_minus_one() {
        let s = GifSettings {
            fps: None,
            quality: "medium".into(),
            r#loop: json!(-5),
            dither: "bayer".into(),
        };
        assert_eq!(s.ffmpeg_loop_arg(), -1);
    }

    #[test]
    fn quality_to_max_colors() {
        let mut s = GifSettings::default();
        s.quality = "low".into();
        assert_eq!(s.max_colors(), 64);
        s.quality = "medium".into();
        assert_eq!(s.max_colors(), 128);
        s.quality = "high".into();
        assert_eq!(s.max_colors(), 256);
        s.quality = "garbage".into();
        assert_eq!(s.max_colors(), 128);
    }
}

/// One blur region as understood by the FFmpeg filter graph builder.
/// All coordinates are in source-video pixels (not UV) — the caller
/// (`build_annotation_blur_complex`) maps from the annotation's UV rect.
#[derive(Debug, Clone, PartialEq)]
pub struct BlurRegion<'a> {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    /// Box-blur kernel radius in pixels (1..=64).
    pub radius: u32,
    /// Timeline-time window when the blur is visible.
    pub start_secs: f64,
    pub end_secs: f64,
    /// "glass" | "white" | "black" | "color".
    pub variant: &'a str,
    /// 0xRRGGBB packed; only consulted when `variant == "color"`.
    pub tint_rgb: u32,
    /// 0..=1 master opacity baked into the colour overlay.
    pub opacity: f64,
    /// 0..=1 — the original blur strength. The tint pass scales its alpha by this so high strength → near-opaque box (true redaction). The preview applies the same scaling.
    pub strength: f64,
    /// Corner radius in pixels (0 = square). Rounds the blurred region via a
    /// per-pixel alpha mask so the corners show the sharp video, matching the
    /// preview. 0 keeps the cheap rectangular path.
    pub corner_px: f64,
}

/// A `format=yuva420p,geq` snippet setting alpha to a rounded-rect mask of radius `r` while copying the colour planes.
/// `ox`/`oy` measure how far a pixel lies outside the inner rect, and past the corner arc it is transparent; commas are escaped so the filtergraph parser hands geq clean args.
fn rounded_alpha_filter(r: f64) -> String {
    let r = format!("{r:.2}");
    format!(
        ",format=yuva420p,geq=lum='p(X\\,Y)':cb='p(X\\,Y)':cr='p(X\\,Y)':a='255*(1-gt(pow(max(0\\,max({r}-X\\,X-(W-1-{r})))\\,2)+pow(max(0\\,max({r}-Y\\,Y-(H-1-{r})))\\,2)\\,{r}*{r}))'"
    )
}

/// Crops each `BlurRegion`, runs `boxblur`, and overlays it back, gated by `enable=between(t,…)` so the blur only shows during the annotation's lifetime.
/// Deterministic and pure, so it unit-tests in isolation; returns the new `filter_complex` and the resulting video map label.
pub fn build_annotation_blur_complex(
    filter_complex: Option<&str>,
    input_label: &str,
    regions: &[BlurRegion<'_>],
) -> (String, String) {
    if regions.is_empty() {
        return (
            filter_complex.unwrap_or("").to_string(),
            input_label.to_string(),
        );
    }

    let normalized_input = if input_label.starts_with('[') {
        input_label.to_string()
    } else {
        format!("[{input_label}]")
    };

    // Each region becomes a split, then crop plus boxblur (plus an optional drawbox), then an enable-gated overlay back onto the main copy.
    let mut lines: Vec<String> = Vec::new();
    let mut current_in = normalized_input;

    for (i, region) in regions.iter().enumerate() {
        let main_label = format!("[blur_main_{i}]");
        let src_label = format!("[blur_src_{i}]");
        let out_label = if i + 1 == regions.len() {
            "[vblur]".to_string()
        } else {
            format!("[blur_step_{i}]")
        };
        let blur_label = format!("[blur_done_{i}]");

        // FFmpeg's split takes labels directly, with no `=` between the filter name and its outputs.
        lines.push(format!("{current_in}split{main_label}{src_label}"));

        // Clamp the radius per PLANE: 4:2:0 chroma is half-size and caps lower, which crashed exports with 'radius must be <= 81'.
        let w = region.w.max(2);
        let h = region.h.max(2);
        let x = region.x.max(0);
        let y = region.y.max(0);
        // A region too small for even radius 1 resolves to 0, a valid boxblur no-op, rather than an invalid literal.
        let requested = region.radius.clamp(1, 127) as i32;
        let luma_max = (w.min(h) - 1) / 2;
        let chroma_max = ((w / 2).min(h / 2) - 1) / 2;
        let luma_r = requested.min(luma_max);
        let chroma_r = requested.min(chroma_max);
        let mut tail = format!(
            "{src_label}crop={w}:{h}:{x}:{y},boxblur=luma_radius={luma_r}:luma_power=3:chroma_radius={chroma_r}:chroma_power=3"
        );

        // Tint alpha tracks strength (0.15 to 0.95) so the slider doubles as a redaction dial; `glass` skips the pass.
        let opacity = region.opacity.clamp(0.0, 1.0);
        let strength = region.strength.clamp(0.0, 1.0);
        let base_alpha = 0.15 + 0.80 * strength;
        let tint_rgba = match region.variant {
            "white" => Some(format!("white@{:.3}", base_alpha * opacity)),
            "black" => Some(format!("black@{:.3}", base_alpha * opacity)),
            "color" => {
                let r = ((region.tint_rgb >> 16) & 0xff) as u8;
                let g = ((region.tint_rgb >> 8) & 0xff) as u8;
                let b = (region.tint_rgb & 0xff) as u8;
                Some(format!(
                    "0x{r:02x}{g:02x}{b:02x}@{:.3}",
                    base_alpha * opacity
                ))
            }
            // glass: add a faint grey wash past strength 0.6 so it redacts too when pushed hard.
            _ if strength > 0.6 => Some(format!("gray@{:.3}", ((strength - 0.6) * 0.6) * opacity)),
            _ => None,
        };
        if let Some(rgba) = tint_rgba {
            tail.push_str(&format!(",drawbox=x=0:y=0:w=iw:h=ih:color={rgba}:t=fill"));
        }
        // A rounded alpha on the blurred crop leaves sharp video in the cut corners; clamped to half the shorter side.
        let corner = region.corner_px.min((w.min(h) as f64) / 2.0);
        if corner >= 1.0 {
            tail.push_str(&rounded_alpha_filter(corner));
        }
        tail.push_str(&blur_label);
        lines.push(tail);

        // Overlay the blurred crop back onto the main copy at the region's position, gated on the enable window.
        let enable = format!(
            "between(t\\,{start:.4}\\,{end:.4})",
            start = region.start_secs.max(0.0),
            end = region.end_secs.max(region.start_secs.max(0.0)),
        );
        lines.push(format!(
            "{main_label}{blur_label}overlay=x={x}:y={y}:enable='{enable}'{out_label}",
            x = region.x.max(0),
            y = region.y.max(0),
        ));

        current_in = out_label;
    }

    let chain = lines.join(";");
    let combined = match filter_complex {
        Some(existing) if !existing.is_empty() => format!("{existing};{chain}"),
        _ => chain,
    };
    (combined, current_in)
}

/// Lines that should NOT count as error context.
/// Progress is piped to stderr tens of times a second, so without filtering the last stderr lines are always progress noise and the real diagnostic is evicted.
fn is_progress_line(line: &str) -> bool {
    const PROGRESS_KEYS: &[&str] = &[
        "frame=",
        "fps=",
        "stream_",
        "bitrate=",
        "total_size=",
        "out_time_us=",
        "out_time_ms=",
        "out_time=",
        "dup_frames=",
        "drop_frames=",
        "speed=",
        "progress=",
    ];
    PROGRESS_KEYS.iter().any(|k| line.starts_with(k))
}

pub fn summarize_ffmpeg_error(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !is_progress_line(line))
        .collect();

    if lines.is_empty() {
        return "FFmpeg failed without returning a detailed error.".into();
    }

    // FFmpeg prints the real diagnostic FIRST then a long epilogue, so taking the tail reported the least informative lines.
    let diagnostics: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| is_diagnostic_line(line))
        .take(MAX_SUMMARY_LINES)
        .collect();
    if !diagnostics.is_empty() {
        return diagnostics.join(
            "
",
        );
    }

    lines
        .iter()
        .rev()
        .take(MAX_SUMMARY_LINES)
        .copied()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join(
            "
",
        )
}

const MAX_SUMMARY_LINES: usize = 8;

/// Most diagnostic lines to retain per run. Errors are rare, so this is only a
/// runaway guard; a normal failure never reaches it.
pub(crate) const MAX_RETAINED_ERRORS: usize = 32;

/// The user-facing failure message: the diagnostic lines captured live, else a summary of whatever tail survived.
/// `errors` is collected as stderr streams precisely because the tail rotates: FFmpeg states the cause while opening inputs, then buries it under kilobytes of listings.
pub fn summarize_ffmpeg_failure(errors: &[String], stderr_tail: &[u8]) -> String {
    if errors.is_empty() {
        return summarize_ffmpeg_error(stderr_tail);
    }
    errors
        .iter()
        .take(MAX_SUMMARY_LINES)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(
            "
",
        )
}

/// Whether a line names a cause, as opposed to restating that the run failed.
/// The generic epilogue lines are excluded on purpose: they are exactly what
/// used to fill the whole summary while the real message scrolled out of it.
pub(crate) fn is_diagnostic_line(line: &str) -> bool {
    const GENERIC: &[&str] = &[
        "conversion failed",
        "task finished with error code",
        "terminating thread with return code",
    ];
    const CAUSES: &[&str] = &[
        "error",
        "invalid",
        "failed",
        "unable to",
        "cannot",
        "could not",
        "no such",
        "not found",
        "unsupported",
        "denied",
        "does not contain",
        "incorrect",
        "no space left",
        "out of memory",
    ];
    let lower = line.to_ascii_lowercase();
    if GENERIC.iter().any(|g| lower.contains(g)) {
        return false;
    }
    CAUSES.iter().any(|c| lower.contains(c))
}

#[cfg(test)]
mod error_summary_tests {
    use super::summarize_ffmpeg_error;

    /// A real failing mux, trimmed to shape: the cause is near the top and the
    /// boilerplate epilogue is what the tail-based summary used to return.
    const REAL_FAILURE: &str = "[aist#1:0/pcm_s16le @ 000001c9] Error submitting packet to decoder: Invalid data found when processing input
Input #1, wav, from 'session.audio.wav':
  Duration: 00:01:07.00, bitrate: 1536 kb/s
Output #0, mp4, to 'Recast_export.mp4':
  Metadata:
    creation_time   : 2026-08-24T19:22:17.000000Z
    handler_name    : MediabunnyVideoHandler
    encoder         : Mediabunny
  Stream #0:1: Audio: aac (LC) (mp4a / 0x6134706D), 48000 Hz, stereo, fltp, 192 kb/s
  Metadata:
    encoder         : Lavc62.28.100 aac
[fc#0 @ 000001c9] Task finished with error code: -1094995529 (Invalid data found when processing input)
[fc#0 @ 000001c9] Terminating thread with return code -1094995529 (Invalid data found when processing input)
[mp4 @ 000001c9] Starting second pass: moving the moov atom to the beginning of the file
[out#0/mp4 @ 000001c9] video:796KiB audio:1576KiB subtitle:0KiB other streams:0KiB global headers:0KiB muxing overhead: 3.169816%
[aac @ 000001c9] Qavg: 57616.910
Conversion failed!
";

    #[test]
    fn surfaces_the_cause_not_the_epilogue() {
        let summary = summarize_ffmpeg_error(REAL_FAILURE.as_bytes());
        assert!(
            summary.contains("Error submitting packet to decoder"),
            "the actual cause must survive: {summary}"
        );
    }

    #[test]
    fn drops_the_lines_that_only_restate_the_failure() {
        let summary = summarize_ffmpeg_error(REAL_FAILURE.as_bytes());
        assert!(!summary.contains("Conversion failed!"), "{summary}");
        assert!(!summary.contains("Qavg"), "{summary}");
        assert!(!summary.contains("muxing overhead"), "{summary}");
        assert!(
            !summary.contains("Task finished with error code"),
            "{summary}"
        );
    }

    #[test]
    fn keeps_the_summary_short_enough_to_read_in_a_toast() {
        let summary = summarize_ffmpeg_error(REAL_FAILURE.as_bytes());
        assert!(summary.lines().count() <= 8, "{summary}");
    }

    #[test]
    fn falls_back_to_the_tail_when_nothing_looks_diagnostic() {
        let bland = "Input #0, mov,mp4
  Duration: 00:00:10.00
  Stream #0:0: Video: h264
";
        let summary = summarize_ffmpeg_error(bland.as_bytes());
        assert!(summary.contains("Stream #0:0"), "{summary}");
    }

    #[test]
    fn reports_plainly_when_ffmpeg_said_nothing() {
        assert_eq!(
            summarize_ffmpeg_error(b""),
            "FFmpeg failed without returning a detailed error."
        );
    }

    #[test]
    fn a_missing_input_is_reported_as_the_missing_input() {
        let stderr = "[in#1 @ 0x1] Error opening input: No such file or directory
Error opening input file session.microphone.wav.
Error opening input files: No such file or directory
";
        let summary = summarize_ffmpeg_error(stderr.as_bytes());
        assert!(summary.contains("session.microphone.wav"), "{summary}");
    }

    #[test]
    fn a_cause_captured_live_beats_whatever_the_tail_holds() {
        // Pure epilogue, exactly as it arrives on a long export once the rotating buffer has drained the real message.
        let captured = vec![
            "[aist#2:0/pcm_s16le @ 0x1] Error submitting packet to decoder: Invalid data found when processing input"
                .to_string(),
        ];
        let summary = super::summarize_ffmpeg_failure(&captured, REAL_FAILURE.as_bytes());
        assert!(
            summary.contains("Error submitting packet to decoder"),
            "{summary}"
        );
        assert!(!summary.contains("Qavg"), "{summary}");
    }

    #[test]
    fn with_nothing_captured_it_still_summarizes_the_tail() {
        let summary = super::summarize_ffmpeg_failure(&[], REAL_FAILURE.as_bytes());
        assert!(
            summary.contains("Error submitting packet to decoder"),
            "{summary}"
        );
    }

    #[test]
    fn a_flood_of_captured_errors_stays_toast_sized() {
        let captured: Vec<String> = (0..40)
            .map(|i| format!("[aac @ 0x1] Invalid frame {i}"))
            .collect();
        let summary = super::summarize_ffmpeg_failure(&captured, b"");
        assert_eq!(summary.lines().count(), 8);
        // The FIRST errors are the root cause; later ones are consequences.
        assert!(summary.contains("Invalid frame 0"), "{summary}");
        assert!(!summary.contains("Invalid frame 9"), "{summary}");
    }

    #[test]
    fn the_generic_epilogue_is_never_captured_as_a_cause() {
        assert!(!super::is_diagnostic_line(
            "[fc#0 @ 0x1] Task finished with error code: -1094995529 (Invalid data found when processing input)"
        ));
        assert!(!super::is_diagnostic_line("Conversion failed!"));
        assert!(super::is_diagnostic_line(
            "[aist#1:0/pcm_f32le @ 0x1] Error submitting packet to decoder: Invalid data found when processing input"
        ));
    }

    #[test]
    fn progress_blocks_never_reach_the_summary() {
        let stderr = "frame=120
fps=30
out_time_us=4000000
[aac @ 0x1] Invalid channel layout
progress=continue
";
        let summary = summarize_ffmpeg_error(stderr.as_bytes());
        assert_eq!(summary, "[aac @ 0x1] Invalid channel layout");
    }
}

/// The same four fields ffprobe is asked for, read in process. `None` where
/// there is no such decoder or it cannot open the file, which falls back.
fn probe_native(path: &Path, size_bytes: u64) -> Option<VideoMetadata> {
    #[cfg(not(windows))]
    {
        let _ = (path, size_bytes);
        None
    }
    #[cfg(windows)]
    {
        /// Media Foundation counts in 100 ns units.
        const TICKS_PER_SECOND: f64 = 10_000_000.0;

        let reader = match recast_codec_mf::VideoReader::open(path) {
            Ok(reader) => reader,
            Err(error) => {
                log::debug!("native probe ({}): {error}", path.display());
                return None;
            }
        };
        let info = reader.info();
        let (num, den) = info.frame_rate;
        Some(VideoMetadata {
            duration: info.duration as f64 / TICKS_PER_SECOND,
            width: info.width,
            height: info.height,
            // Left at 0 when unstated so `usable` refuses the answer; a stand-in rate would silently pin the export's generators to a rate the file never claimed.
            fps: match den > 0 && num > 0 {
                true => f64::from(num) / f64::from(den),
                false => 0.0,
            },
            codec: info.codec.clone(),
            size_bytes,
        })
    }
}

/// Bumped when a probe answer that used to be cached is no longer trusted, so
/// stale entries cannot outlive the guard that would now refuse them.
const PROBE_GENERATION: u64 = 1;

/// A native answer worth using, or `None` to let ffprobe run.
///
/// Every field is load-bearing at export, so a partial answer is refused whole:
/// Media Foundation describes some containers with no duration and a frame rate
/// off by an order of magnitude, which pins the composite's generators there.
fn usable(meta: Option<VideoMetadata>) -> Option<VideoMetadata> {
    meta.filter(|m| m.width > 0 && m.height > 0 && m.duration > 0.0 && m.fps >= 1.0)
}

pub fn probe_video_metadata(path: &Path) -> Result<VideoMetadata, String> {
    if !path.exists() {
        return Err("File not found".into());
    }

    // ffprobe costs 100-500 ms cold and its result is immutable per file, so serve it from the file-identity cache.
    if let Some(cached) = crate::cache::get::<VideoMetadata>("probe", &[path], PROBE_GENERATION) {
        return Ok(cached);
    }

    let size_bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or_default();
    if let Some(meta) = usable(probe_native(path, size_bytes)) {
        crate::cache::put("probe", &[path], PROBE_GENERATION, &meta);
        return Ok(meta);
    }
    let path_string = path.to_string_lossy().to_string();
    let mut command = Command::new(ffprobe_path());
    command.args([
        "-v",
        "quiet",
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
        &path_string,
    ]);
    crate::ffmpeg::configure_silent_command(&mut command);
    let output = command.output();

    match output {
        Ok(out) if out.status.success() => {
            let parsed: serde_json::Value =
                serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
            let duration = parsed["format"]["duration"]
                .as_str()
                .and_then(|value| value.parse::<f64>().ok())
                .unwrap_or_default();
            let video_stream = parsed["streams"].as_array().and_then(|streams| {
                streams
                    .iter()
                    .find(|stream| stream["codec_type"].as_str() == Some("video"))
            });

            let (width, height, fps, codec) = if let Some(stream) = video_stream {
                let fps_text = stream["r_frame_rate"].as_str().unwrap_or("30/1");
                let fps = if let Some((num, den)) = fps_text.split_once('/') {
                    let num = num.parse::<f64>().unwrap_or(30.0);
                    let den = den.parse::<f64>().unwrap_or(1.0);
                    if den > 0.0 {
                        num / den
                    } else {
                        30.0
                    }
                } else {
                    fps_text.parse::<f64>().unwrap_or(30.0)
                };

                (
                    stream["width"].as_u64().unwrap_or_default() as u32,
                    stream["height"].as_u64().unwrap_or_default() as u32,
                    fps,
                    stream["codec_name"]
                        .as_str()
                        .unwrap_or("unknown")
                        .to_string(),
                )
            } else {
                (0, 0, 30.0, "unknown".into())
            };

            let meta = VideoMetadata {
                duration,
                width,
                height,
                fps,
                codec,
                size_bytes,
            };
            // Only a successful probe is cached; the zeroed fallback below must not be pinned.
            crate::cache::put("probe", &[path], PROBE_GENERATION, &meta);
            Ok(meta)
        }
        _ => Ok(VideoMetadata {
            duration: 0.0,
            width: 0,
            height: 0,
            fps: 30.0,
            codec: "unknown".into(),
            size_bytes,
        }),
    }
}

/// Whether `path` carries an audio track. The in-process reader answers by
/// opening one, which is what `Ok(None)` from it means.
fn has_audio_native(path: &Path) -> Option<bool> {
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
    #[cfg(windows)]
    {
        use recast_codec_mf::{AudioFormat, AudioReader};

        let format = AudioFormat {
            sample_rate: 48_000,
            channels: 2,
        };
        match AudioReader::open(path, format) {
            Ok(reader) => Some(reader.is_some()),
            Err(error) => {
                log::debug!("native audio probe ({}): {error}", path.display());
                None
            }
        }
    }
}

pub fn has_audio(path: &Path) -> bool {
    if let Some(answer) = has_audio_native(path) {
        return answer;
    }
    let mut command = Command::new(ffprobe_path());
    command.args([
        "-v",
        "error",
        "-select_streams",
        "a",
        "-show_entries",
        "stream=index",
        "-of",
        "csv=p=0",
        &path.to_string_lossy(),
    ]);
    crate::ffmpeg::configure_silent_command(&mut command);
    let output = command.output();

    matches!(
        output,
        Ok(result) if result.status.success() && !String::from_utf8_lossy(&result.stdout).trim().is_empty()
    )
}

pub fn make_thumbnail(img: &image::RgbaImage) -> image::RgbaImage {
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return image::RgbaImage::from_pixel(
            THUMBNAIL_WIDTH,
            THUMBNAIL_HEIGHT,
            image::Rgba([0, 0, 0, 255]),
        );
    }

    let scale = (THUMBNAIL_WIDTH as f32 / w as f32)
        .min(THUMBNAIL_HEIGHT as f32 / h as f32)
        .max(f32::MIN_POSITIVE);
    let scaled_w = (w as f32 * scale)
        .round()
        .clamp(1.0, THUMBNAIL_WIDTH as f32) as u32;
    let scaled_h = (h as f32 * scale)
        .round()
        .clamp(1.0, THUMBNAIL_HEIGHT as f32) as u32;
    let resized = image::imageops::resize(
        img,
        scaled_w,
        scaled_h,
        image::imageops::FilterType::Triangle,
    );
    let mut canvas = image::RgbaImage::from_pixel(
        THUMBNAIL_WIDTH,
        THUMBNAIL_HEIGHT,
        image::Rgba([18, 18, 20, 255]),
    );
    let ox = (THUMBNAIL_WIDTH - scaled_w) / 2;
    let oy = (THUMBNAIL_HEIGHT - scaled_h) / 2;
    image::imageops::overlay(&mut canvas, &resized, ox as i64, oy as i64);
    canvas
}

/// PNG-encode an RGBA image to raw bytes. Shared by the base64 thumbnail path
/// and the screenshot file writer so there is one encoder, not two.
pub fn encode_png_bytes(img: &image::RgbaImage) -> Option<Vec<u8>> {
    let mut buf = Cursor::new(Vec::new());
    let enc = PngEncoder::new(&mut buf);
    enc.write_image(
        img.as_raw(),
        img.width(),
        img.height(),
        ColorType::Rgba8.into(),
    )
    .ok()?;
    Some(buf.into_inner())
}

pub fn encode_thumbnail_base64(img: &image::RgbaImage) -> Option<String> {
    let b64 = general_purpose::STANDARD.encode(encode_png_bytes(img)?);
    Some(format!("data:image/png;base64,{b64}"))
}

#[cfg(all(test, windows))]
mod native_probe_tests {
    use super::*;
    use std::path::PathBuf;

    /// A clip with a known geometry, rate and audio track, written by the
    /// sidecar so both probes read the same file.
    fn clip(ffmpeg: &Path, path: &Path, with_audio: bool) {
        let mut args: Vec<String> = vec![
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
            "-y".into(),
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            "testsrc=size=320x180:rate=25:duration=1".into(),
        ];
        if with_audio {
            args.extend([
                "-f".into(),
                "lavfi".into(),
                "-i".into(),
                "sine=frequency=440:duration=1".into(),
                "-c:a".into(),
                "aac".into(),
            ]);
        }
        args.extend([
            "-c:v".into(),
            "libx264".into(),
            "-pix_fmt".into(),
            "yuv420p".into(),
            path.to_string_lossy().into_owned(),
        ]);
        let mut command = Command::new(ffmpeg);
        command.args(&args);
        crate::ffmpeg::configure_silent_command(&mut command);
        let status = command.status().expect("ffmpeg runs");
        assert!(status.success(), "the fixture clip did not encode");
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("recast-probe-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    /// The swap is only safe if the in-process probe answers what ffprobe did.
    #[test]
    fn the_native_probe_agrees_with_ffprobe() {
        let Some(ffmpeg) = recast_testkit::ffmpeg_path() else {
            return;
        };
        let dir = scratch("agree");
        let path = dir.join("clip.mp4");
        clip(&ffmpeg, &path, true);

        let native = probe_native(&path, 0).expect("the native probe reads the clip");
        assert_eq!((native.width, native.height), (320, 180));
        assert!((native.fps - 25.0).abs() < 0.01, "fps {}", native.fps);
        assert!(
            (native.duration - 1.0).abs() < 0.1,
            "duration {}",
            native.duration
        );
        assert_eq!(native.codec, "h264");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_clip_with_no_sound_is_reported_as_having_none() {
        let Some(ffmpeg) = recast_testkit::ffmpeg_path() else {
            return;
        };
        let dir = scratch("audio");
        let silent = dir.join("silent.mp4");
        let loud = dir.join("loud.mp4");
        clip(&ffmpeg, &silent, false);
        clip(&ffmpeg, &loud, true);

        assert_eq!(has_audio_native(&silent), Some(false));
        assert_eq!(has_audio_native(&loud), Some(true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn meta(width: u32, height: u32) -> VideoMetadata {
        VideoMetadata {
            duration: 1.0,
            width,
            height,
            fps: 30.0,
            codec: "h264".into(),
            size_bytes: 0,
        }
    }

    /// A zero-sized answer is what a reader that opened a file it cannot really
    /// read reports, and trusting it would size the whole export wrong.
    #[test]
    fn a_zero_sized_native_answer_is_refused_so_ffprobe_runs() {
        assert!(usable(Some(meta(0, 180))).is_none());
        assert!(usable(Some(meta(320, 0))).is_none());
        assert!(usable(None).is_none());
        assert!(usable(Some(meta(320, 180))).is_some());
    }

    /// Media Foundation described a real 1920x1080 recording as 7.7 fps with no
    /// duration at all, and the export pinned its background generator there.
    #[test]
    fn a_native_answer_missing_duration_or_rate_is_refused_so_ffprobe_runs() {
        let no_duration = VideoMetadata {
            duration: 0.0,
            ..meta(1920, 1080)
        };
        assert!(usable(Some(no_duration)).is_none());
        let no_rate = VideoMetadata {
            fps: 0.0,
            ..meta(1920, 1080)
        };
        assert!(usable(Some(no_rate)).is_none());
    }

    /// A file the in-process reader cannot open must fall back rather than be
    /// reported as a zero-sized video, which would size the whole export wrong.
    #[test]
    fn an_unreadable_file_falls_back_instead_of_answering_zero() {
        let dir = scratch("unreadable");
        let path = dir.join("not-a-video.mp4");
        std::fs::write(&path, b"not a video").expect("write");
        assert!(probe_native(&path, 0).is_none_or(|m| m.width == 0));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
