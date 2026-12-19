//! Runtime-schema controls and cancellable, bounded display previews.
//! No processor identity or implementation belongs in this module.
pub(crate) mod picker;
mod dropdown;
use crate::dropdown::Dropdown;
use dropdown::DropdownTarget;
mod preview_disk;
mod source_indicator;
mod fullscreen_bar;
pub(crate) use source_indicator::{ClipStatus, draw_source_summary};
use crate::app::{Mode, PageViewport};
use picker::Picker;
use crate::canvas::{ BarPosition, CanvasVideo, Canvas, ButtonBar, PreviewButton, PreviewTransport, TimelineAttachment};
use abner_processor_api::{VideoFrame, FramePixels, PixelFormat};
use crate::{
    app::{
        CUT_STATUS_H, HEADER_H,
        INSPECTOR_PATH, Icon, Key, RAIL_GRIP_H,
        RAIL_INSPECTOR_H, SECTION_HEAD_H, SOURCE_INK, SOURCE_RING,
        SOURCE_SUBTLE, WORKSPACE_DIM,
        draw_panel_button,
        draw_icon, draw_rail_grip, hex_color, mix,
        ui_label, fmt_time,
    },
    player::Rgba,
    probe::VideoInfo,
    render::{
        Align, Item, RENDER_THUMB_SLOT, RENDER_THUMBS, RectItem, RectPx, TextBg, TextItem,
        ThumbUpload, Upload, VAlign, VideoMode,
    },
};
use abner_processor_api::{
    Cancellation, Capabilities, Category, Descriptor, Frame, FrameProgress, InputRequirement, Progress, Rate,
    Registry, Role, ScaleOption, Session,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Condvar, Mutex, mpsc},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

/// `processors.preview_cache_mb`'s default, for a `Panel` nobody configured.
pub const DEFAULT_PREVIEW_BYTES: usize = 1024 * 1024 * 1024;
const FRAMES: usize = 24;
const BLUE: [f32; 4] = [0.04, 0.33, 0.7, 1.0];
/// Compact processor rows (Figma rail): 30px rows on a 3px gap, inside a
/// rounded group box with 7px padding.
const CARD_PITCH: f32 = 33.0;
const ROW_H: f32 = 30.0;
const GROUP_PAD: f32 = 7.0;
const PIPELINE_BUTTON_H: f32 = 32.;
const PIPELINE_FOOTER_H: f32 = PIPELINE_BUTTON_H + 2. * GROUP_PAD;

/// Height of the processor cards and their gaps, including empty row space.
fn pipeline_rows_height(count: usize) -> f32 {
    ROW_H + (count.max(3) - 1) as f32 * CARD_PITCH
}
pub(crate) const SOURCE_SUMMARY_H: f32 = 63.0;
/// The rail's auto-layout padding in the Process frame: every section is
/// inset this far from the rail's edges.
const RAIL_PAD_X: f32 = 15.0;

fn rail_section(viewport: PageViewport, y: f32, h: f32) -> RectPx {
    RectPx { x: viewport.panel_x + RAIL_PAD_X, y, w: viewport.panel_width - 2. * RAIL_PAD_X, h }
}
const RAIL_PAD_Y: f32 = 14.0;
/// The host's own setting in a processor's settings object: how much to
/// shrink the frame before the stage (1 = off; 2 and 4 pick the stage's 2x /
/// 4x model, declared through `Factory::scales`). Stripped before the plugin
/// sees the settings. Topaz's "Focus Fix", for any processor that upscales.
const DOWNSIZE_KEY: &str = "$downsize";
/// The plugin's view of a settings object and the host's downsize factor.
fn split_downsize(settings: &Value) -> (Value, usize) {
    let mut plain = settings.clone();
    let factor = plain
        .as_object_mut()
        .and_then(|m| m.remove(DOWNSIZE_KEY))
        .and_then(|v| v.as_u64())
        .map_or(1, |f| f.max(1) as usize);
    (plain, factor)
}
/// Resolve host-owned downsize settings before calling the processor.
pub(crate) fn stage_settings(
    factory: &dyn abner_processor_api::Factory,
    raw: &Value,
) -> Result<(Value, usize), String> {
    let (mut settings, factor) = split_downsize(raw);
    if factor > 1 {
        let option = factory
            .scales()
            .into_iter()
            .find(|s| s.factor == factor)
            .ok_or_else(|| format!(
                "{}: no {factor}x model to bring a 1/{factor} input back to size",
                factory.descriptor().name
            ))?;
        if let (Some(map), Some(overlay)) = (settings.as_object_mut(), option.settings.as_object()) {
            map.extend(overlay.clone());
        }
    }
    Ok((settings, factor))
}

/// A processor can limit expensive integer settings for interactive previews.
/// Apply only to the render's copy, before constructing its session cache key.
fn limit_preview_settings(settings: &mut Value, schema: &Value) {
    let Some(fields) = schema["properties"].as_object() else { return };
    for (key, field) in fields {
        let Some(limit) = field["x-preview-maximum"].as_u64() else { continue };
        if settings[key].as_u64().is_some_and(|value| value > limit) {
            settings[key] = json!(limit);
        }
    }
}

/// The Downsize input row for a processor declaring `scales`: Off plus one
/// choice per 2x / 4x model it offers. None when it offers neither.
fn downsize_field(scales: &[ScaleOption]) -> Option<Field> {
    let mut choices = vec![Choice {
        value: json!(1),
        title: Some("Off".into()),
        description: Some("The stage sees the frame at its native size.".into()),
    }];
    for (factor, label) in [(2usize, "1/2 · 2x model"), (4, "1/4 · 4x model")] {
        if scales.iter().any(|s| s.factor == factor) {
            choices.push(Choice {
                value: json!(factor),
                title: Some(label.into()),
                description: Some(format!(
                    "Shrink each dimension to 1/{factor}, then run the {factor}× model to restore roughly the input size."
                )),
            });
        }
    }
    (choices.len() > 1).then(|| Field {
        key: DOWNSIZE_KEY.into(),
        title: "Downsize input".into(),
        kind: Kind::Enum(choices),
        default: Some(json!(1)),
        required: false,
        description: Some(
            "Run an upscale model on a smaller copy of the input to rebuild soft detail. The matching model overrides your Scale setting.".into(),
        ),
    })
}
/// The page's footer bar: the Timeline's height, since it carries the same
/// kind of button (Render frame, drawn as the cut footer's Split).
const FOOTER_H: f32 = CUT_STATUS_H;
/// A frame being rendered: the source palette's amber, pulsed while busy.
const RENDERING: u32 = 0xe6ac69;
/// A failed render's outline and title in the progress panel.
const RENDER_ERROR: u32 = 0xff5a5f;
/// Figma Switch: a 27px thumb travel, settling in 180ms with ease-out.
const SWITCH_SLIDE_S: f32 = 0.18;
#[derive(Clone, Copy)]
struct SwitchSlide {
    from: f32,
    at: Instant,
}
impl SwitchSlide {
    fn position(self, on: bool, now: Instant) -> f32 {
        let t = (now.duration_since(self.at).as_secs_f32() / SWITCH_SLIDE_S).clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        self.from + (f32::from(on) - self.from) * eased
    }
}

/// Rows ease into the insertion gap, then settle on drop or cancellation.
const CARD_SLIDE_S: f32 = 0.16;
#[derive(Clone, Copy)]
struct CardSlide {
    from: (f32, f32),
    to: (f32, f32),
    at: Instant,
}
impl CardSlide {
    fn offset(self, now: Instant) -> (f32, f32) {
        let t = (now.duration_since(self.at).as_secs_f32() / CARD_SLIDE_S).clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - t).powi(3);
        (self.from.0 + (self.to.0 - self.from.0) * ease,
            self.from.1 + (self.to.1 - self.from.1) * ease)
    }
}
#[derive(Clone, Copy)]
struct CardDrag {
    origin: (f32, f32),
    rect: RectPx,
    viewport: PageViewport,
    active: bool,
    target: Option<usize>,
}

/// What one Render press covers from the playhead: the button's label, its
/// name in sentences, and the length as source frames or whole seconds.
/// Below this canvas width the bar takes a second row: the lengths on the
/// first, the loop switch and Preview on the second.
pub(crate) const TWO_ROW_BAR_W: f32 = 440.;
const LENGTHS: [(&str, &str, u32, u32); 4] = [
    ("1f", "frame", 1, 0),
    ("5f", "5 frames", 5, 0),
    ("1s", "1 second", 0, 1),
    ("5s", "5 seconds", 0, 5),
];
/// Processor identity above the presets. Taller windows also show its description.
const INFO_H: f32 = 76.0;
const INFO_DESCRIPTION_H: f32 = 75.0;
/// The default processor icon's index among the renderer's bundled SVGs.
const PROCESSOR_ICON: usize = 12;
const RENDER_ROW: f32 = 44.0;
const RENDER_PITCH: f32 = 48.0;
const RENDER_PAD: f32 = 10.;
/// One Render press, kept in the renders pane: where it was made and the
/// whole chain as it stood, so a click puts the page back there. Its frames
/// are tagged with `id` in RAM. Completed snapshots can also be opened from disk.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Render {
    #[serde(skip)]
    archive: Option<std::path::PathBuf>,
    #[serde(skip)]
    archived_frames: usize,
    #[serde(skip)]
    id: u64,
    /// The first rendered frame's time (the playhead until one arrives).
    time: f64,
    /// Playback rate is available even while the worker owns the registry.
    rate: f64,
    /// Every processor in chain order: id, enabled, settings.
    stages: Vec<(String, bool, Value)>,
    #[serde(default)]
    presets: BTreeMap<String, String>,
    focus: String,
    /// The source it was rendered from (`Panel::input_owner`).
    #[serde(skip)]
    owner: usize,
    /// The enabled stages' names, and what was asked for ("5 frames").
    chain: String,
    what: String,
    /// Its cell among the atlas's `RENDER_THUMBS`, and whether it is filled.
    #[serde(skip)]
    slot: usize,
    #[serde(skip)]
    thumbed: bool,
    #[serde(skip)]
    frames: usize,
    elapsed: Option<Duration>,
}
/// A rendered frame as an atlas cell: cover-cropped to 16:9 and box-sampled.
fn thumbnail(rgba: &[u8], dims: [u32; 2]) -> Vec<u8> {
    let (tw, th) = (crate::recent::THUMB_W as usize, crate::recent::THUMB_H as usize);
    let (w, h) = (dims[0] as usize, dims[1] as usize);
    let mut out = vec![0u8; tw * th * 4];
    if w == 0 || h == 0 || rgba.len() < w * h * 4 {
        return out;
    }
    let (cw, ch) = if w * th > h * tw { ((h * tw / th).max(1), h) } else { (w, (w * th / tw).max(1)) };
    let (ox, oy) = ((w - cw) / 2, (h - ch) / 2);
    for y in 0..th {
        for x in 0..tw {
            let mut sum = [0u32; 4];
            for sy in 0..3 {
                for sx in 0..3 {
                    let px = ox + ((x * 3 + sx) * cw / (tw * 3)).min(cw - 1);
                    let py = oy + ((y * 3 + sy) * ch / (th * 3)).min(ch - 1);
                    let at = (py * w + px) * 4;
                    for c in 0..4 {
                        sum[c] += rgba[at + c] as u32;
                    }
                }
            }
            for c in 0..4 {
                out[(y * tw + x) * 4 + c] = (sum[c] / 9) as u8;
            }
        }
    }
    out
}

/// One choice of a selector: `enum` gives bare values, `oneOf` of
/// `{"const", "title", "description"}` names and explains each.
#[derive(Clone, Debug)]
struct Choice {
    value: Value,
    title: Option<String>,
    description: Option<String>,
}
#[derive(Clone, Debug)]
enum Kind {
    Number { min: f64, max: f64, integer: bool },
    Enum(Vec<Choice>),
    Bool,
    Text,
    Spatial { key:String, crop:bool },
    Unsupported,
}
#[derive(Clone, Debug)]
struct Field {
    key: String,
    title: String,
    kind: Kind,
    default: Option<Value>,
    required: bool,
    /// The schema's `description`: the setting's hover tooltip.
    description: Option<String>,
}
impl Field {
    fn choice(&self, value: &Value) -> Option<&Choice> {
        match &self.kind {
            Kind::Enum(choices) => choices.iter().find(|c| &c.value == value),
            _ => None,
        }
    }
    /// The tooltip for this setting at `value`: what the setting does, then
    /// what the current choice does. None when the schema explains neither.
    fn tooltip(&self, value: &Value) -> Option<String> {
        let choice = self.choice(value).and_then(|c| {
            c.description.as_ref().map(|d| match &c.title {
                Some(t) => format!("{t}: {d}"),
                None => format!("{}: {d}", display_value(&c.value)),
            })
        });
        match (&self.description, choice) {
            (Some(d), Some(c)) => Some(format!("{d}\n\n{c}")),
            (Some(d), None) => Some(d.clone()),
            (None, c) => c,
        }
    }
    /// The value as the editor shows it: a choice's title when it has one.
    fn shown(&self, value: &Value) -> String {
        self.choice(value)
            .and_then(|c| c.title.clone())
            .unwrap_or_else(|| value.as_str().map(str::to_owned).unwrap_or_else(|| display_value(value)))
    }
}
// Reserve the largest painted radius (the hover ring), not just the thumb.
const SLIDER_HOVER_RADIUS: f32 = 10.0;
fn slider_span(row: RectPx) -> (f32, f32) {
    (row.x + SLIDER_HOVER_RADIUS, (row.w - 2.0 * SLIDER_HOVER_RADIUS).max(1.0))
}
fn slider_value(row:RectPx)->RectPx {RectPx{x:row.x+row.w-40.,y:row.y,w:40.,h:20.}}
fn spatial_button(row:RectPx)->RectPx { RectPx{x:row.x,y:row.y+if row.w<122. {33.}else{21.},w:row.w.min(97.),h:62.} }
/// A mask input's control: the same tile as the paired crop tiles, but the
/// row's full width at the picture's usual 16:9, over two buttons.
fn mask_tile_h(w:f32)->f32 { ((w-8.)*9./16.).round()+8. }
fn mask_pitch(w:f32)->f32 { 21.+mask_tile_h(w)+8.+28.+15. }
fn mask_tile(row:RectPx)->RectPx { RectPx{x:row.x,y:row.y+21.,w:row.w,h:mask_tile_h(row.w)} }
/// Paint / Edit mask, then Autodetect: the footer's label + keycap buttons.
fn mask_buttons(row:RectPx)->[RectPx;2] {
    let t=mask_tile(row);let w=(row.w-8.)/2.;
    [0.,1.].map(|i|RectPx{x:row.x+i*(w+8.),y:t.y+t.h+8.,w,h:28.})
}
// Small coverage cells keep previews independent of the editor's full-size mask texture.
fn draw_mask_preview(items: &mut Vec<Item>, r: RectPx, dims: [usize;2], pixels: &[u8]) {
    let [w,h] = dims;
    if w == 0 || h == 0 || w.checked_mul(h) != Some(pixels.len()) { return; }
    let cols = w.min(64); let rows = h.min(36);
    for y in 0..rows { for x in 0..cols {
        let selected = (y*h/rows..(y+1)*h/rows).any(|py|
            pixels[py*w+x*w/cols..py*w+(x+1)*w/cols].iter().any(|&p|p!=0));
        if selected { items.push(Item::Rect(RectItem::new(RectPx {x:r.x+x as f32*r.w/cols as f32,y:r.y+y as f32*r.h/rows as f32,w:r.w/cols as f32,h:r.h/rows as f32},[0.,0.35,1.,0.65]))); }
    }}
}
pub(crate) fn draw_region_preview(items: &mut Vec<Item>, r: RectPx, dims: [usize;2], region: [usize;4]) {
    let [w,h] = dims; if w==0 || h==0 {return;}
    let [x,y,rw,rh] = region;
    let area = RectPx { x:r.x+x as f32/w as f32*r.w,y:r.y+y as f32/h as f32*r.h,w:rw as f32/w as f32*r.w,h:rh as f32/h as f32*r.h };
    for dim in [RectPx{x:r.x,y:r.y,w:r.w,h:area.y-r.y},RectPx{x:r.x,y:area.y+area.h,w:r.w,h:r.y+r.h-area.y-area.h},RectPx{x:r.x,y:area.y,w:area.x-r.x,h:area.h},RectPx{x:area.x+area.w,y:area.y,w:r.x+r.w-area.x-area.w,h:area.h}] {
        if dim.w>0. && dim.h>0. { items.push(Item::Rect(RectItem::new(dim,[0.,0.,0.,0.7]))); }
    }
    items.push(Item::Rect(RectItem {border_w:1.,border_color:[0.,0.6,1.,1.],..RectItem::new(area,[0.;4])}));
}
fn choices(s: &Value) -> Option<Vec<Choice>> {
    let text = |v: &Value| v.as_str().map(str::to_owned);
    if let Some(e) = s["enum"].as_array().filter(|v| !v.is_empty()) {
        return Some(e.iter().map(|v| Choice { value: v.clone(), title: None, description: None }).collect());
    }
    let one_of = s["oneOf"].as_array().filter(|v| !v.is_empty())?;
    one_of
        .iter()
        .map(|c| {
            c.get("const").map(|v| Choice {
                value: v.clone(),
                title: text(&c["title"]),
                description: text(&c["description"]),
            })
        })
        .collect()
}
fn fields(schema: &Value) -> Vec<Field> {
    let Some(properties) = schema["properties"].as_object() else {
        return vec![];
    };
    // Lowest `propertyOrder` first; properties without one follow, by key.
    let mut ordered: Vec<_> = properties.iter().collect();
    ordered.sort_by(|a, b| {
        let at = |s: &Value| s["propertyOrder"].as_f64().unwrap_or(f64::INFINITY);
        at(a.1).total_cmp(&at(b.1)).then_with(|| a.0.cmp(b.0))
    });
    ordered
        .into_iter()
        .map(|(key, s)| {
            let kind = if let Some(c) = choices(s) {
                Kind::Enum(c)
            } else {
                match s["type"].as_str() {
                    Some("number" | "integer") => {
                        match (s["minimum"].as_f64(), s["maximum"].as_f64()) {
                            (Some(min), Some(max))
                                if min.is_finite()
                                    && max.is_finite()
                                    && min < max
                                    && (s["type"] != "integer" || min.ceil() <= max.floor()) =>
                            {
                                Kind::Number {
                                    min,
                                    max,
                                    integer: s["type"] == "integer",
                                }
                            }
                            _ => Kind::Text,
                        }
                    }
                    Some("boolean") => Kind::Bool,
                    Some("string") => Kind::Text,
                    _ => Kind::Unsupported,
                }
            };
            Field {
                key: key.clone(),
                title: s["title"].as_str().unwrap_or(key).into(),
                kind,
                default: s.get("default").cloned(),
                required: schema["required"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|v| v == key)),
                description: s["description"].as_str().filter(|d| !d.trim().is_empty()).map(str::to_owned),
            }
        })
        .collect()
}
fn defaults(fields: &[Field]) -> Value {
    Value::Object(
        fields
            .iter()
            .filter_map(|f| f.default.clone().map(|v| (f.key.clone(), v)))
            .collect(),
    )
}
/// A probed rate as the rational the API speaks: integer and NTSC rates
/// exactly, anything else to a thousandth.
pub(crate) fn rational(fps: f64) -> Rate {
    for den in [1u32, 1001, 1000] {
        let num = (fps * den as f64).round();
        if num >= 1.0 && num < u32::MAX as f64 && (num / den as f64 - fps).abs() < 1e-6 * fps.max(1.0) {
            return [num as u32, den];
        }
    }
    [((fps * 1000.0).round() as u32).max(1), 1000]
}
fn rate_fps(r: Rate) -> f64 {
    r[0] as f64 / r[1] as f64
}
fn same_rate(a: Rate, b: Rate) -> bool {
    u64::from(a[0]) * u64::from(b[1]) == u64::from(b[0]) * u64::from(a[1])
}
/// Whether any stage declares an output rate different from its input's.
pub(crate) fn retimes(
    registry: &Registry,
    chain: &[(String, Value)],
    fps: f64,
) -> Result<bool, String> {
    Ok(!same_rate(chain_rate(registry, chain, fps)?, rational(fps)))
}
/// The rate the chain delivers for a source at `fps`, each stage declaring
/// its output for the one before it.
pub(crate) fn chain_rate(registry: &Registry, chain: &[(String, Value)], fps: f64) -> Result<Rate, String> {
    let mut rate = rational(fps);
    for (id, settings) in chain {
        let factory = registry.get(id)?;
        let (settings, _) = stage_settings(factory, settings)?;
        rate = factory.output_rate(&settings, rate)?;
        if rate.contains(&0) || rate_fps(rate) > 1000.0 {
            return Err(format!("{}: unsupported output frame rate", factory.descriptor().name));
        }
    }
    Ok(rate)
}
/// The frame size as people say it: the K classes go by the long side, so a
/// scope crop or a portrait clip of a 4K frame is still 4K; below them, the
/// short side as lines.
fn resolution_label(dims: [u32; 2]) -> String {
    let (long, short) = (dims[0].max(dims[1]), dims[0].min(dims[1]));
    match long {
        7680..=8192 => "8K".into(),
        5760..=6144 => "6K".into(),
        5120 => "5K".into(),
        3840..=4096 => "4K".into(),
        _ => format!("{short}P"),
    }
}
fn resolution_tags(dims: [u32; 2], fps: f64) -> [String; 2] {
    // A fractional rate is cut to one decimal, never rounded up: 23.976 reads
    // 23.9, so it cannot be taken for a true 24.
    let cadence = if (fps - fps.round()).abs() < 1e-6 { format!("{fps:.0}") }
        else { format!("{:.1}", (fps * 10.).floor() / 10.) };
    [resolution_label(dims), format!("{cadence}FPS")]
}
/// The last two badges describe an encoded file. In-memory previews have only
/// output dimensions and cadence until an encoder writes them to a container.
pub(crate) fn format_badges(bounds: figleaf::Rect, title: Option<String>, role: String, encode_reason: Option<&'static str>, dims: [u32; 2], fps: f64,
    file: Option<(&std::path::Path, &str)>) -> Item {
    let [resolution, cadence] = resolution_tags(dims, fps);
    let (codec, container) = file.map_or_else(Default::default, |(path, codec)| (
        codec.to_uppercase(), path.extension().unwrap_or_default().to_string_lossy().to_uppercase(),
    ));
    let color = if role == "SOURCE" { 0x36ffe1 } else { 0xff49ed };
    Item::SourceFormatTags { bounds, card_title: None, title, lead: (role, color), encode_reason, labels: [if encode_reason.is_none() { "COPY" } else { "ENCODE" }.into(), resolution, cadence, codec, container] }
}

pub(crate) fn fullscreen_badge_bounds(cell: RectPx, picture: RectPx, row: usize) -> figleaf::Rect {
    let x = picture.x.max(cell.x) + 8.;
    // Use the top letterbox when possible, otherwise overlay the picture.
    let y = (picture.y - 32.).max(cell.y + 8.) + 14. * row as f32;
    figleaf::Rect::new(x, y, (cell.x + cell.w - 8. - x).max(0.), 11.)
}

fn numeric(min: f64, max: f64, integer: bool, fraction: f64) -> Value {
    let v = min + fraction.clamp(0.0, 1.0) * (max - min);
    if integer {
        json!(v.round().clamp(min.ceil(), max.floor()) as i64)
    } else {
        json!((v * 10000.0).round() / 10000.0)
    }
}
fn text_value(field: &Field, schema: &Value, text: &str) -> Result<Option<Value>, String> {
    if text.is_empty() && !field.required {
        return Ok(None);
    }
    let value = match schema["properties"][&field.key]["type"].as_str() {
        Some("integer") => json!(text.parse::<i64>().map_err(|_| "Enter an integer")?),
        Some("number") => {
            let n = text.parse::<f64>().map_err(|_| "Enter a number")?;
            if !n.is_finite() {
                return Err("Enter a finite number".into());
            }
            json!(n)
        }
        _ => json!(text),
    };
    let s = &schema["properties"][&field.key];
    if let Some(n) = value.as_f64()
        && (s["minimum"].as_f64().is_some_and(|min| n < min)
            || s["maximum"].as_f64().is_some_and(|max| n > max))
    {
        return Err("Value is outside the allowed range".into());
    }
    Ok(Some(value))
}

struct Request {
    inputs: crate::spatial::JobInputs,
    generation: u64,
    chain: Vec<(String, Value)>,
    target: Option<f64>,
    info: VideoInfo,
    start: f64,
    end: Option<f64>,
    cancel: Cancellation,
    /// Bytes allowed for the section's processed frames
    /// (`processors.preview_cache_mb`); the frame count follows from it.
    budget: usize,
}
/// A Render press the worker has not finished: everything it was asked for,
/// kept so it can be submitted when its turn comes, or again after a newer
/// press took the worker from it.
struct Job {
    id: u64,
    /// `frames_key` when it was pressed: where its frames belong.
    key: String,
    inputs: crate::spatial::JobInputs,
    chain: Vec<(String, Value)>,
    target: Option<f64>,
    info: VideoInfo,
    start: f64,
    end: Option<f64>,
    /// The playhead it was pressed at, and the output frames it should deliver.
    at: f64,
    expected: usize,
    status: String,
}
struct Mailbox {
    pending: Option<(Request, Option<Render>)>,
    stop: bool,
    /// Drop the sessions kept from the last render (`Worker::release`).
    release: bool,
}
struct Worker {
    active: Arc<Mutex<Vec<Cancellation>>>,
    mailbox: Arc<(Mutex<Mailbox>, Condvar)>,
    rx: mpsc::Receiver<Event>,
    live: LiveProgress,
}
type LiveProgress = Arc<Mutex<Option<(u64, StageFeedback)>>>;
struct StageFeedback {
    name: String,
    index: usize,
    count: usize,
    /// The stage's latest phase-local report: detail, never the total bar.
    progress: Progress,
    /// The stage's report for its current call (the frame bar); cleared when
    /// the call returns.
    frame: Option<FrameProgress>,
    rates: RateSnapshot,
}
/// One stage's live reporting state in a preview render: both reporters and
/// the call boundaries publish a full snapshot into the worker's live slot.
struct StageLive {
    live: Option<LiveProgress>,
    generation: u64,
    name: String,
    index: usize,
    count: usize,
    frames: Arc<AtomicU64>,
    state: Mutex<(StageClock, Progress, Option<FrameProgress>)>,
}
impl StageLive {
    fn publish(&self, state: &(StageClock, Progress, Option<FrameProgress>)) {
        if let Some(live) = &self.live {
            // One latest snapshot: tile callbacks never fill the frame channel
            // or leave the UI displaying a queue of obsolete percentages.
            *live.lock().unwrap() = Some((self.generation, StageFeedback {
                name: self.name.clone(), index: self.index, count: self.count,
                progress: state.1.clone(), frame: state.2.clone(), rates: state.0.rates,
            }));
        }
    }
    fn phase(&self, progress: Progress) {
        let mut state = self.state.lock().unwrap();
        state.0.sample(&progress, self.frames.load(Ordering::Relaxed), Instant::now());
        state.1 = progress;
        self.publish(&state);
    }
    fn frame(&self, frame: Option<FrameProgress>) {
        let mut state = self.state.lock().unwrap();
        if frame.is_none() && state.2.is_none() { return; }
        state.2 = frame;
        self.publish(&state);
    }
}
#[derive(Clone, Copy)]
struct RateSnapshot {
    frames: u64,
    started: Instant,
    phase_started: Instant,
    baseline: u64,
}
impl RateSnapshot {
    fn output_fps(&self, now: Instant) -> Option<f64> {
        let seconds = now.saturating_duration_since(self.started).as_secs_f64();
        (self.frames > 0 && seconds > 0.0).then(|| self.frames as f64 / seconds)
    }
    fn eta(&self, p: &Progress, now: Instant) -> Option<f64> {
        let total = p.total.filter(|t| *t > 0)?;
        if p.completed >= total { return Some(0.0); }
        let done = p.completed.checked_sub(self.baseline)?;
        let seconds = now.saturating_duration_since(self.phase_started).as_secs_f64();
        (done > 0 && seconds >= 0.25).then(|| seconds / done as f64 * (total - p.completed) as f64)
    }
}
struct StageClock {
    rates: RateSnapshot,
    phase: String,
    completed: u64,
    total: Option<u64>,
}
impl StageClock {
    fn new(now: Instant) -> Self {
        Self { rates: RateSnapshot { frames: 0, started: now, phase_started: now, baseline: 0 },
            phase: String::new(), completed: 0, total: None }
    }
    fn sample(&mut self, p: &Progress, frames: u64, now: Instant) -> RateSnapshot {
        if p.phase != self.phase || p.total != self.total || p.completed < self.completed {
            self.rates.phase_started = now;
            self.rates.baseline = p.completed;
        }
        self.phase.clone_from(&p.phase);
        self.completed = p.completed;
        self.total = p.total;
        self.rates.frames = frames;
        self.rates
    }
}
/// A playhead time as m:ss for a render's row.
fn clock_label(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}
/// A length of time in the one unit that reads best: 35.0s, 12.4min, 5.6hr.
fn span_label(seconds: f64) -> String {
    if seconds < 60.0 { format!("{seconds:.1}s") }
    else if seconds < 3600.0 { format!("{:.1}min", seconds / 60.0) }
    else { format!("{:.1}hr", seconds / 3600.0) }
}
fn remaining_label(seconds: f64) -> String {
    let seconds = seconds.ceil().max(0.0) as u64;
    if seconds >= 3600 { format!("{}h {:02}m", seconds / 3600, seconds / 60 % 60) }
    else if seconds >= 60 { format!("{}m {:02}s", seconds / 60, seconds % 60) }
    else { format!("{seconds}s") }
}
impl StageFeedback {
    /// The phase-local fraction: the stage's own detail, not the frame's.
    fn fraction(&self) -> Option<f32> {
        self.progress.fraction().map(|f| f as f32)
    }
    /// How far the stage's current call is: the frame bar.
    fn frame_fraction(&self) -> Option<f64> {
        self.frame.as_ref().and_then(FrameProgress::fraction)
    }
    /// The status line: the call's steps when the stage reports them.
    fn status(&self) -> String {
        match &self.frame {
            Some(f) => format!("{} · {} · step {}/{}", self.name,
                if f.phase.trim().is_empty() { "Processing" } else { &f.phase },
                f.completed.min(f.total), f.total),
            None => stage_status(&self.name, &self.progress),
        }
    }
}
use crate::render_log::{Kind as LogKind, RenderLog};
/// Rows the Process page's Render Log pane shows.
const LOG_ROWS: usize = 5;
#[cfg(test)]
const LOG_PITCH: f32 = crate::render_log::PITCH;
const PROGRESS_H: f32 = crate::render_log::HEADER_H + 8.0 + LOG_ROWS as f32 * crate::render_log::PITCH + 7.0;
enum Event {
    Frame(u64, Preview),
    Progress(u64, usize, usize),
    Archived(u64, Box<preview_disk::Writer>),
    Done(u64, Result<(), String>),
}
fn stage_status(name: &str, progress: &Progress) -> String {
    let phase = if progress.phase.trim().is_empty() {
        "Processing"
    } else {
        &progress.phase
    };
    match progress.total.filter(|total| *total > 0) {
        Some(total) => format!(
            "{name} · {phase} · {:.0}% of phase",
            (progress.completed.min(total) as f64 / total as f64 * 100.0).floor()
        ),
        None => format!("{name} · {phase} · working"),
    }
}
fn role_label(c: Capabilities) -> &'static str {
    match c.role {
        Role::Generator => "Generator",
        Role::Processor => "Processor",
        Role::PostProcessor => "Post-processor",
    }
}
fn input_label(c: Capabilities) -> String {
    match c.input {
        InputRequirement::Unspecified => "input needs undeclared".into(),
        InputRequirement::IndependentFrame => "one frame".into(),
        InputRequirement::Window { before, after } => {
            format!("context −{before} / +{after} frames")
        }
        InputRequirement::WholeClip => "needs entire clip".into(),
        InputRequirement::Recurrent { startup_frames } => {
            format!("segment history · {startup_frames}-frame startup")
        }
        InputRequirement::Batch { min_frames, max_frames } => {
            format!("batches {min_frames}–{max_frames} frames · padded tails")
        }
    }
}
#[cfg(test)]
fn capability_label(c: Capabilities) -> String {
    format!("{} · {}", role_label(c), input_label(c))
}
fn category_label(categories: &[Category]) -> String {
    if categories.is_empty() {
        "Uncategorized".into()
    } else {
        categories
            .iter()
            .map(Category::label)
            .collect::<Vec<_>>()
            .join(" · ")
    }
}
/// Stage boundaries remain visible even for legacy sessions without callbacks.
struct ReportingSession {
    inner: Box<dyn Session>,
    report: abner_processor_api::ProgressReporter,
    frames: Arc<AtomicU64>,
    callbacks: Arc<AtomicU64>,
    /// Runs at the start and end of every call: a frame report describes
    /// only the call it came from.
    call_boundary: Arc<dyn Fn() + Send + Sync>,
}
impl Session for ReportingSession {
    fn configure_input_rate(&mut self, rate: abner_processor_api::Rate) -> Result<(), String> { self.inner.configure_input_rate(rate) }
    fn format_pairs(&self) -> Vec<abner_processor_api::FormatPair> { self.inner.format_pairs() }
    fn configure_format(&mut self, pair: abner_processor_api::FormatPair) -> Result<(), String> { self.inner.configure_format(pair) }
    fn process_video(&mut self, input: VideoFrame) -> Result<Vec<VideoFrame>, String> {
        let before = self.callbacks.load(Ordering::Relaxed);
        if before == 0 { (self.report)(Progress { phase: "Processing".into(), completed: 0, total: None }); }
        (self.call_boundary)();
        let result = self.inner.process_video(input);
        (self.call_boundary)();
        if let Ok(frames) = &result { self.frames.fetch_add(frames.len() as u64, Ordering::Relaxed); }
        if self.callbacks.load(Ordering::Relaxed) == before { (self.report)(self.inner.progress()); }
        result
    }
    fn finish_video(&mut self) -> Result<Vec<VideoFrame>, String> {
        let before = self.callbacks.load(Ordering::Relaxed);
        if before == 0 { (self.report)(Progress { phase: "Finishing buffered frames".into(), completed: 0, total: None }); }
        (self.call_boundary)();
        let result = self.inner.finish_video();
        (self.call_boundary)();
        if let Ok(frames) = &result { self.frames.fetch_add(frames.len() as u64, Ordering::Relaxed); }
        if self.callbacks.load(Ordering::Relaxed) == before { (self.report)(self.inner.progress()); }
        result
    }
    fn process(&mut self, input: Frame) -> Result<Vec<Frame>, String> {
        let before = self.callbacks.load(Ordering::Relaxed);
        if before == 0 { (self.report)(Progress {
            phase: "Processing".into(),
            completed: 0,
            total: None,
        }); }
        (self.call_boundary)();
        let result = self.inner.process(input);
        (self.call_boundary)();
        if let Ok(frames) = &result { self.frames.fetch_add(frames.len() as u64, Ordering::Relaxed); }
        if self.callbacks.load(Ordering::Relaxed) == before { (self.report)(self.inner.progress()); }
        result
    }
    fn finish(&mut self) -> Result<Vec<Frame>, String> {
        let before = self.callbacks.load(Ordering::Relaxed);
        if before == 0 { (self.report)(Progress {
            phase: "Finishing buffered frames".into(),
            completed: 0,
            total: None,
        }); }
        (self.call_boundary)();
        let result = self.inner.finish();
        (self.call_boundary)();
        if let Ok(frames) = &result { self.frames.fetch_add(frames.len() as u64, Ordering::Relaxed); }
        if self.callbacks.load(Ordering::Relaxed) == before { (self.report)(self.inner.progress()); }
        result
    }
    // Held-back frames count as they arrive; a drain renders nothing to report.
    fn drain(&mut self) -> Result<Vec<Frame>, String> {
        let result = self.inner.drain();
        if let Ok(frames) = &result { self.frames.fetch_add(frames.len() as u64, Ordering::Relaxed); }
        result
    }
    fn drain_video(&mut self) -> Result<Vec<VideoFrame>, String> {
        let result = self.inner.drain_video();
        if let Ok(frames) = &result { self.frames.fetch_add(frames.len() as u64, Ordering::Relaxed); }
        result
    }
    fn reset(&mut self) -> bool {
        self.inner.reset()
    }
    fn output_dimensions(&self) -> [usize; 2] {
        self.inner.output_dimensions()
    }
    fn cancellation(&self) -> Cancellation {
        self.inner.cancellation()
    }
    fn progress(&self) -> Progress {
        self.inner.progress()
    }
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Preview {
    /// The processed picture. The original is not kept: the Source view
    /// shows the display player's own frame (audit P6).
    #[serde(skip)]
    after: Rgba,
    /// Its pixels or size differ from the original it was paired with.
    changed: bool,
    output: [u32; 2],
    /// Some stage was fed a downsized copy of its input.
    downsized: bool,
    /// The output frame's own time and length, seconds: a retimed chain
    /// puts new frames between the source's.
    pts: f64,
    duration: f64,
    /// The original paired with it: the latest source frame at or before
    /// `pts` (the same frame unless the chain retimes).
    source_pts: f64,
    elapsed: f64,
    /// The `Render` it belongs to; the panel stamps it on arrival.
    #[serde(skip)]
    render: u64,
}
impl Worker {
    fn new(registry: Arc<Mutex<Registry>>) -> Self {
        let mailbox = Arc::new((
            Mutex::new(Mailbox {
                pending: None,
                stop: false,
                release: false,
            }),
            Condvar::new(),
        ));
        // At most one section in flight plus its completion; the UI clears stale events.
        let (tx, rx) = mpsc::sync_channel(FRAMES + 2);
        let shared = mailbox.clone();
        let active = Arc::new(Mutex::new(Vec::new()));
        let active_worker = active.clone();
        let live = LiveProgress::default();
        let live_worker = live.clone();
        std::thread::spawn(move || {
            // The last render's sessions, so the next press with the same
            // settings resets them instead of creating them (sessions stay on
            // the thread that made them, so this is the worker's own).
            let mut kept = Kept::default();
            loop {
                let (request, archive) = {
                    let (lock, cv) = &*shared;
                    let mut m = lock.lock().unwrap();
                    while m.pending.is_none() && !m.stop && !m.release {
                        m = cv.wait(m).unwrap();
                    }
                    if m.stop {
                        break;
                    }
                    if std::mem::take(&mut m.release) {
                        kept.clear();
                    }
                    let Some(request) = m.pending.take() else { continue };
                    request
                };
                kept.writer = archive.and_then(|r| preview_disk::warn(preview_disk::Writer::new(r)));
                let generation = request.generation;
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    render_with(&*registry, &request, &tx, Some(&active_worker), Some(&live_worker), &mut kept)
                }))
                .unwrap_or_else(|_| {
                    kept.clear();
                    Err("Processor panicked; preview stopped".into())
                });
                if let Some(mut writer) = kept.writer.take()
                    && result.is_ok() && request.cancel.check().is_ok()
                    && preview_disk::warn(writer.finish()).is_some()
                {
                    let _ = tx.send(Event::Archived(generation, Box::new(writer)));
                }
                active_worker.lock().unwrap().clear();
                if tx.send(Event::Done(generation, result)).is_err() {
                    break;
                }
            }
        });
        Self {
            mailbox,
            rx,
            active,
            live,
        }
    }
    fn cancel(&self) {
        for c in self.active.lock().unwrap().iter() {
            c.cancel();
        }
    }
    /// Drop the sessions kept for the next render: the sources changed, or
    /// an export is about to create its own.
    fn release(&self) {
        let (lock, cv) = &*self.mailbox;
        lock.lock().unwrap().release = true;
        cv.notify_one();
    }
    fn submit(&self, request: Request, archive: Option<Render>) {
        let (lock, cv) = &*self.mailbox;
        lock.lock().unwrap().pending = Some((request, archive));
        cv.notify_one();
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        let (lock, cv) = &*self.mailbox;
        let mut m = lock.lock().unwrap();
        m.stop = true;
        m.pending = None;
        cv.notify_one();
    }
}
#[cfg(test)]
fn render(
    registry: &impl crate::processing_source::RegistryAccess,
    r: &Request,
    tx: &mpsc::SyncSender<Event>,
    active: Option<&Mutex<Vec<Cancellation>>>,
    live: Option<&LiveProgress>,
) -> Result<(), String> {
    render_with(registry, r, tx, active, live, &mut Default::default())
}
/// What the preview worker keeps from one render to the next: the sessions
/// (audit P3) and the host decoder (P4), each reused only when it matches.
#[derive(Default)]
struct Kept {
    writer: Option<preview_disk::Writer>,
    sessions: abner_processing::reuse::Pool,
    decoder: Option<crate::processing_source::NativeSource>,
}
impl Kept {
    fn clear(&mut self) {
        self.sessions.clear();
        self.decoder = None;
    }
}
/// [`render_inner`], then keep the sessions it used for the next render
/// unless it failed for a reason other than being cancelled.
fn render_with(
    registry: &impl crate::processing_source::RegistryAccess,
    r: &Request,
    tx: &mpsc::SyncSender<Event>,
    active: Option<&Mutex<Vec<Cancellation>>>,
    live: Option<&LiveProgress>,
    kept: &mut Kept,
) -> Result<(), String> {
    let result = render_inner(registry, r, tx, active, live, kept);
    kept.sessions.settle(result.is_ok() || r.cancel.check().is_err());
    result
}
fn render_inner(
    // Locked only for set-up: sessions, the chain's rate, the source.
    registry: &impl crate::processing_source::RegistryAccess,
    r: &Request,
    tx: &mpsc::SyncSender<Event>,
    active: Option<&Mutex<Vec<Cancellation>>>,
    live: Option<&LiveProgress>,
    kept: &mut Kept,
) -> Result<(), String> {
    r.cancel.check()?;
    // Process at native display dimensions. The first processor may provide an
    // exact source decoder; otherwise preserve the host decoder's native layout.
    // Negotiate precision through the chain and quantize only for display/export.
    // Unsupported wide-gamut/HDR source paths retain the host's SDR conversion.
    check_processable(&r.info.path)?;
    let [w, h] = [r.info.width, r.info.height];
    r.inputs.validate_geometry(w,h)?;
    let downsized = r.chain.iter().any(|(_, s)| split_downsize(s).1 > 1);
    let mut references = abner_processing::source_reference::SourceReferences::default();
    let (mut sessions, dims) = registry.with(|registry| -> Result<_, String> {
    let mut sessions: Vec<Box<dyn Session>> = Vec::new();
    let mut dims = [w as usize, h as usize];
    let mut stage_rate = rational(r.info.fps);
    for (index, (id, raw)) in r.chain.iter().enumerate() {
        let factory = registry.get(id)?;
        if index>0 && r.inputs.bindings.get(id).is_some_and(|b|!b.is_empty()) {return Err("Spatial inputs currently require the first enabled processor; move this processor first".into());}
        let (mut settings, downsize) = stage_settings(factory, raw)?;
        limit_preview_settings(&mut settings, &factory.descriptor().settings_schema);
        if downsize > 1 && r.inputs.bindings.get(id).is_some_and(|b| !b.is_empty()) {
            return Err("Downsize input cannot be combined with spatial inputs".into());
        }
        let stage_dims = Downsized::dimensions(dims, downsize);
        let settings = &settings;
        let caps = factory.capabilities();
        if !matches!(caps.role, Role::Processor)
            || matches!(caps.input, InputRequirement::WholeClip)
        {
            return Err(format!(
                "{}: generator / whole-clip execution is not supported by frame previews",
                factory.descriptor().name
            ));
        }
        if !factory.supports_preview() {
            return Err(format!(
                "{} does not support frame previews",
                factory.descriptor().name
            ));
        }
        let name = factory.descriptor().name;
        let generation = r.generation;
        let count = r.chain.len();
        let live = live.cloned();
        let frames = Arc::new(AtomicU64::new(0));
        let counted = frames.clone();
        let stage = Arc::new(StageLive {
            live, generation, name, index, count, frames: counted,
            state: Mutex::new((StageClock::new(Instant::now()), Progress::default(), None)),
        });
        let report: abner_processor_api::ProgressReporter = Arc::new({
            let stage = stage.clone();
            move |progress| stage.phase(progress)
        });
        report(Progress { phase: "Preparing processor".into(), completed: 0, total: None });
        // Reset and reused when the last render had this stage with these
        // settings at this size; the spatial inputs are bound per render.
        let key = format!("{id}|{settings}|{}x{}", stage_dims[0], stage_dims[1]);
        let mut made = kept.sessions.take(key, || factory.create(stage_dims[0], stage_dims[1], settings))?;
        made.configure_input_rate(stage_rate)?;
        references.attach(made.as_mut());
        stage_rate = factory.output_rate(settings, stage_rate)?;
        let mut session = abner_processor_api::bind(factory, made, r.inputs.bindings.get(id).cloned().unwrap_or_default())?;
        if let Some(target) = r.target {
            session.set_preview_target((target * 1e6).round() as i64, [1, 1_000_000]);
        }
        let callbacks = Arc::new(AtomicU64::new(0));
        let observed = callbacks.clone();
        let detailed = report.clone();
        session.set_progress_reporter(Arc::new(move |progress| {
            observed.fetch_add(1, Ordering::Relaxed);
            detailed(progress);
        }));
        session.set_frame_progress_reporter(Arc::new({
            let stage = stage.clone();
            move |frame| stage.frame(Some(frame))
        }));
        let session: Box<dyn Session> = Box::new(ReportingSession {
            inner: session,
            report,
            frames,
            callbacks,
            call_boundary: Arc::new(move || stage.frame(None)),
        });
        let session = Downsized::wrap(session, downsize, r.budget)?;
        dims = session.output_dimensions();
        if dims.contains(&0)
            || dims.iter().any(|d| *d > 8192)
            || dims[0] * dims[1] * 8 > r.budget
        {
            return Err(
                "Processor output exceeds the preview memory budget (processors.preview_cache_mb)"
                    .into(),
            );
        }
        if let Some(active) = active {
            active.lock().unwrap().push(session.cancellation());
        }
        r.cancel.check()?;
        sessions.push(session);
    }
    Ok((sessions, dims))
    })?;
    // Decoder formats are discovered on the first native frame, then fixed for
    // the segment. The display's RGBA8 format never becomes the processor input.
    let mut format_plan: Option<abner_processing::negotiation::FormatPlan> = None;
    let [ow, oh] = dims;
    if ow < 2 || oh < 2 || ow > 8192 || oh > 8192 {
        return Err("Unsupported preview output dimensions".into());
    }
    // Only the processed picture is kept (audit P6): the original is the
    // display player's own frame.
    let per_frame = ow * oh * 4;
    if per_frame > r.budget {
        return Err(
            "A native-size processed frame exceeds the preview memory budget (processors.preview_cache_mb)"
                .into(),
        );
    }
    // The original is converted only to tell whether the stage changed any
    // pixel, which a change of size already answers.
    let same_size = [w as usize, h as usize] == [ow, oh];
    let count = (r.budget / per_frame).max(1);
    let fps = r.info.fps;
    if !fps.is_finite() || fps <= 0.0 || fps > 1000.0 {
        return Err("Preview needs a valid frame rate".into());
    }
    // A retimed chain emits frames on its own grid; each is paired with the
    // latest original at or before it instead of the original it replaces.
    let retimed = registry.with(|registry| retimes(registry, &r.chain, fps))?;
    if retimed {
        crate::media_metadata::require_constant_rate(&r.info.path)?;
    }
    let mut last_out: Option<i64> = None;
    // The decoder the last render left, when it is for this file and size.
    let mut source = registry.with(|registry| crate::processing_source::Source::open_kept(registry,r.chain.first().map(|s|s.0.as_str()),&r.info.path,w,h,fps,&mut kept.decoder))?;
    let pairs = sessions.iter().map(|s| s.format_pairs()).collect();
    // A frame preview is an isolated input, including for recurrent/batch models.
    // finish() lets implementations pad their own short input without replaying
    // the segment. Segment rendering retains the normal streaming contract.
    let decode_start = r.target.unwrap_or(r.start);
    source.seek(decode_start)?;
    let started = Instant::now();
    let mut originals = BTreeMap::new();
    let received = std::cell::Cell::new(0usize);
    let mut emit = |frames: Vec<VideoFrame>,
                    originals: &mut BTreeMap<i64, (Option<Rgba>, f64)>|
     -> Result<bool, String> {
        let mut delivered = false;
        for frame in frames {
            r.cancel.check()?;
            if r.target.is_none() && received.get() >= count { break; }
            // The format plan validated it; only the geometry is checked here.
            if frame.width != ow || frame.height != oh {
                return Err("Preview processor changed its declared geometry or time base".into());
            }
            // A retimer may count in its own time base (1/rate is natural);
            // everything here keys on the microseconds the inputs carry.
            let micros = |t: i64| {
                (t as i128 * frame.time_base[0] as i128 * 1_000_000 + frame.time_base[1] as i128 / 2)
                    .div_euclid(frame.time_base[1] as i128) as i64
            };
            let frame = VideoFrame {
                pts: micros(frame.pts),
                duration: micros(frame.pts + frame.duration) - micros(frame.pts),
                time_base: [1, 1_000_000],
                ..frame
            };
            let (before, source_pts) = if retimed {
                if last_out.is_some_and(|l| frame.pts <= l) {
                    return Err("Retimed output timestamps must strictly increase".into());
                }
                last_out = Some(frame.pts);
                let (&key, (before, source_pts)) = originals
                    .range(..=frame.pts)
                    .next_back()
                    .ok_or("Retimed output frame precedes every source frame")?;
                let paired = (before.clone(), *source_pts);
                // Outputs arrive in order: nothing older can pair again.
                *originals = originals.split_off(&key);
                paired
            } else {
                originals
                    .remove(&frame.pts)
                    .ok_or("Preview requires timestamp-preserving output frames (or a declared output rate)")?
            };
            let FramePixels::Rgba8(rgba) = frame.pixels else { return Err("preview format mismatch".into()); };
            // Targeted requests feed exactly one decoded source frame. Its
            // timestamp may differ from the requested grid (container timing,
            // rounded rates or a clamped end seek). Never discard its completed
            // output using the old history-replay timestamp filter.
            received.set(received.get() + 1);
            delivered = true;
            let preview = Preview {
                changed: before.is_none_or(|b| *b != *rgba),
                after: rgba,
                downsized,
                output: [ow as u32, oh as u32],
                // Keep an isolated, timestamp-preserving preview attached
                // to the playhead position that requested it. source_pts
                // still records the actual decoded frame for inspection.
                pts: if retimed { frame.pts as f64 / 1e6 }
                    else { r.target.unwrap_or(frame.pts as f64 / 1e6) },
                duration: frame.duration as f64 / 1e6,
                source_pts,
                elapsed: started.elapsed().as_secs_f64(),
                render: 0,
            };
            if let Some(writer) = &mut kept.writer
                && preview_disk::warn(writer.frame(&preview)).is_none()
            {
                kept.writer = None;
            }
            tx.send(Event::Frame(r.generation, preview))
                .map_err(|_| "Preview closed")?;
        }
        Ok(delivered)
    };
    let decode_count = if r.target.is_some() { 1 } else { count };
    // The chain's side: each prepared input with its "before" picture and
    // source time, from the reader thread or read inline.
    type Item = (VideoFrame, Option<Rgba>, f64);
    let mut run = |next_item: &mut dyn FnMut() -> Result<Option<Item>, String>| -> Result<(), String> {
        for decoded in 0..decode_count {
            if r.target.is_some() {
                let _ = tx.try_send(Event::Progress(r.generation, decoded, decode_count));
            }
            let Some((input, before, source_pts)) = next_item()? else {
                break;
            };
            references.capture_video(&input, r.budget)?;
            let pts = (source_pts * 1e6).round() as i64;
            if originals.len() >= count { return Err("Processor buffered too many frames for preview".into()); }
            originals.insert(pts, (before, source_pts));
            if format_plan.is_none() {
                format_plan = Some(abner_processing::negotiation::FormatPlan::new(&mut sessions, input.format, PixelFormat::Rgba8)?);
            }
            let plan = format_plan.as_ref().unwrap();
            let mut delivered = emit(
                plan.process(&mut sessions, 0, vec![input], &r.cancel, r.budget)?,
                &mut originals,
            )?;
            plan.drain(&mut sessions, &r.cancel, r.budget, |frames| {
                delivered |= emit(frames, &mut originals)?;
                Ok::<(), String>(())
            })?;
            // A targeted preview is complete once its output arrives. Dropping the
            // sessions here avoids starting another batch or flushing unwanted tails.
            if delivered && (r.target.is_some() || received.get() >= count) { return Ok(()); }
        }
        r.cancel.check()?;
        for i in 0..sessions.len() {
            let Some(plan) = &format_plan else { break; };
            let mut delivered = emit(
                plan.finish_stage(&mut sessions, i, &r.cancel, r.budget)?,
                &mut originals,
            )?;
            plan.drain(&mut sessions, &r.cancel, r.budget, |frames| {
                delivered |= emit(frames, &mut originals)?;
                Ok::<(), String>(())
            })?;
            if delivered && (r.target.is_some() || received.get() >= count) { return Ok(()); }
        }
        if received.get() == 0 {
            return Err("No preview frames at this position".into());
        }
        if !retimed && !originals.is_empty() {
            return Err("Processor did not return all preview frames".into());
        }
        Ok(())
    };
    // The reader's side, the export's own preparation: the timeline's crops and
    // the conversion to the first stage's format; the "before" picture, there
    // only to tell whether pixels changed, is the decoded frame's display branch
    // (the source validated it as it decoded).
    let mut prep = crate::media_io::Prep::uncropped(
        (w, h),
        r.inputs.crops.clone(),
        r.end.unwrap_or(f64::INFINITY),
        pairs,
        PixelFormat::Rgba8,
    );
    let prepared = |prep: &mut crate::media_io::Prep, read: &mut dyn FnMut() -> Result<Option<VideoFrame>, String>| -> Result<Option<Item>, String> {
        let Some(f) = read()? else { return Ok(None) };
        let source_pts = f.pts as f64 * f.time_base[0] as f64 / f.time_base[1] as f64;
        if r.end.is_some_and(|end| source_pts >= end - 1e-6) {
            return Ok(None);
        }
        let before = if same_size { Some(abner_processing::color::rgba8_validated(&f)?) } else { None };
        Ok(prep.prepare(f)?.map(|input| (input, before, source_pts)))
    };
    match source.into_native() {
        // A segment decodes and prepares on its own thread while the chain
        // runs (audit P1); one frame has nothing to overlap.
        Ok(mut native) if r.target.is_none() => {
            let result = std::thread::scope(|scope| {
                let (to_chain, from_reader) = mpsc::sync_channel(1);
                let reader = &mut native;
                let cancel = &r.cancel;
                let prepared = &prepared;
                scope.spawn(move || loop {
                    let item = prepared(&mut prep, &mut || reader.read(cancel));
                    let last = !matches!(item, Ok(Some(_)));
                    if to_chain.send(item).is_err() || last {
                        break;
                    }
                });
                // Returning drops `from_reader`, which stops the reader.
                run(&mut || from_reader.recv().unwrap_or_else(|_| Err("Preview reader stopped".into())))
            });
            kept.decoder = Some(native);
            result
        }
        Ok(mut native) => {
            let result = run(&mut || prepared(&mut prep, &mut || native.read(&r.cancel)));
            kept.decoder = Some(native);
            result
        }
        Err(mut source) => run(&mut || prepared(&mut prep, &mut || source.read(&r.cancel))),
    }
}
/// A stage fed a spline-shrunk copy of its input (the Downsize input row):
/// the frame goes in at 1/factor and the stage's own factor-x model brings
/// it back to size. Spatial inputs are refused upstream, so `process` is
/// the only way in.
pub(crate) struct Downsized {
    inner: Box<dyn Session>,
    factor: usize,
}

impl Downsized {
    pub(crate) fn dimensions(dims: [usize; 2], factor: usize) -> [usize; 2] {
        dims.map(|dim| (dim / factor).max(1))
    }

    pub(crate) fn wrap(
        session: Box<dyn Session>,
        factor: usize,
        budget: usize,
    ) -> Result<Box<dyn Session>, String> {
        if factor == 1 {
            return Ok(session);
        }
        let inner = abner_processing::negotiation::Rgb16Boundary::new(session, budget)?;
        Ok(Box::new(Self { inner: Box::new(inner), factor }))
    }
}

impl Session for Downsized {
    fn configure_input_rate(&mut self, rate: abner_processor_api::Rate) -> Result<(), String> { self.inner.configure_input_rate(rate) }
    fn set_preview_target(&mut self, pts: i64, time_base: [u32; 2]) {
        self.inner.set_preview_target(pts, time_base);
    }
    fn set_progress_reporter(&mut self, reporter: abner_processor_api::ProgressReporter) {
        self.inner.set_progress_reporter(reporter);
    }
    fn set_frame_progress_reporter(&mut self, reporter: abner_processor_api::FrameProgressReporter) {
        self.inner.set_frame_progress_reporter(reporter);
    }
    fn process(&mut self, input: Frame) -> Result<Vec<Frame>, String> {
        let [w, h] = Self::dimensions([input.width, input.height], self.factor);
        let pixels = crate::resample::spline_resize_rgb16(&input.pixels, input.width, input.height, w, h);
        self.inner.process(Frame { width: w, height: h, pixels, ..input })
    }
    fn finish(&mut self) -> Result<Vec<Frame>, String> {
        self.inner.finish()
    }
    fn drain(&mut self) -> Result<Vec<Frame>, String> {
        self.inner.drain()
    }
    fn reset(&mut self) -> bool {
        self.inner.reset()
    }
    fn output_dimensions(&self) -> [usize; 2] {
        self.inner.output_dimensions()
    }
    fn cancellation(&self) -> Cancellation {
        self.inner.cancellation()
    }
    fn progress(&self) -> Progress {
        self.inner.progress()
    }
}
#[cfg(test)]
pub(crate) use abner_processing::process_chain;

fn check_processable(path: &std::path::Path) -> Result<(), String> {
    crate::probe::metadata(path, Duration::from_secs(5))
        .map_err(|e| e.to_string())?
        .check_processable()
}


pub struct Panel {
    declarations: BTreeMap<String,Vec<abner_processor_api::SpatialInputDescriptor>>,
    inputs: crate::spatial::JobInputs,
    input_owner:usize,
    source_bindings: BTreeMap<usize,abner_processor_api::ChainBindings>,
    /// Mask inputs already offered the source's `<name>.mask.png` sidecar
    /// (owner, stage, key): once each, so clearing the mask keeps it clear.
    sidecar_seeded: std::collections::HashSet<(usize,String,String)>,
    pub editor_request: Option<(String,String,bool)>,
    /// The pending `editor_request` wants the mask editor's Autodetect panel up.
    pub editor_autodetect: bool,
    /// The request came from Paint mask (M): the editor opens on Manual.
    pub editor_paint: bool,
    pub active_editor: Option<(String,String,bool)>,
    /// The app's embedded mask/crop editor is up: its bar covers the
    /// viewer's top strip, so the picture fits below it (`picture_area`).
    pub editor_bar: bool,
    preset_dir: Option<std::path::PathBuf>,
    user_presets: BTreeMap<String,std::path::PathBuf>,
    preset_name: Option<String>,
    dropdown: Option<Dropdown<DropdownTarget>>,
    /// Shared with the worker (locked for a whole render), so the page can
    /// ask the chain's output rate without waiting on one, and Export can
    /// hand the same registry to its own job.
    registry: Arc<Mutex<Registry>>,
    pub open: bool,
    descriptors: Vec<Descriptor>,
    descriptions: BTreeMap<String, String>,
    build_statuses: BTreeMap<String, String>,
    selected: usize,
    saved: Vec<Value>,
    selected_presets: BTreeMap<String, String>,
    enabled: Vec<bool>,
    /// Membership is independent of bypass: the installed catalog starts outside the chain.
    added: Vec<bool>,
    picker: Option<Picker>,
    pub(crate) picker_applied: bool,
    switch_slides: Vec<Option<SwitchSlide>>,
    supported: Vec<bool>,
    capabilities: Vec<Capabilities>,
    categories: Vec<Vec<Category>>,
    /// Each processor's declared integer upscales (`Factory::scales`).
    scales: Vec<Vec<ScaleOption>>,
    /// Last pointer position, for the rail's hover states.
    cursor: (f32, f32),
    detail_fold: crate::app::SidebarFold,
    pub seek: Option<f64>,
    pub toggle_play: bool,
    time: f64,
    pub segment_start: f64,
    pub timeline_revision: u64,
    /// The timeline's kept ranges in source time, when it removed anything:
    /// the transport shows and scrubs the OUTPUT, so a cut is not on it.
    pub keeps: Vec<(f64, f64)>,
    duration: f64,
    fps: f64,
    source: usize,
    source_dims: [u32; 2],
    pub(crate) source_status: ClipStatus,
    list_scroll: f32,
    /// The active catalog chip.
    filter: picker::CatalogFilter,
    starred: std::collections::BTreeSet<String>,
    scrubbing: bool,
    filename: String,
    source_codec: String,
    fields: Vec<Field>,
    settings: Value,
    worker: Option<Worker>,
    /// The chain's output rate, the cadence the page steps and scrubs at,
    /// and what it was computed for (source rate + chain).
    rate: f64,
    retimed: bool,
    rate_key: String,
    /// `processors.preview_cache_mb` in bytes: bounds each section's paired
    /// frames on the worker and the rendered frames kept across the timeline.
    budget: usize,
    generation: u64,
    cancel: Cancellation,
    pending_preview: Option<(usize, &'static str)>,
    context: Option<(std::path::PathBuf, u64, Option<u64>)>,
    frames: Vec<Preview>,
    /// The chain `frames` was rendered through (`chain_key`), and earlier
    /// chains' frames: switching a stage off and on again, or reselecting,
    /// brings its renders back. Shares `budget` with `frames`, oldest out.
    frames_key: String,
    stash: Vec<(String, Vec<Preview>)>,
    status: String,
    busy: bool,
    feedback: Option<StageFeedback>,
    render_result: Option<bool>,
    /// Why the last render failed (not a cancel): shown in the progress
    /// panel until the next render or settings change, and turns its Render
    /// button into Redo.
    render_error: Option<String>,
    /// The Render Log pane: what this session's renders reported. Hidden
    /// until a preview is asked for; closing it keeps the lines.
    log: RenderLog,
    /// Fullscreen shows the log only while a render runs, unless something
    /// went wrong: then it stays until closed or the next render starts.
    log_held: bool,
    /// The seek bar fullscreen shows on pointer motion (`fullscreen_bar`).
    bar: fullscreen_bar::FullscreenBar,
    /// The app's shared zoom and centre, as last drawn: where the picture
    /// sits for the view buttons that rest on it.
    pub(crate) view: (f32, (f32, f32)),
    /// The header's right toggle folded the settings column away: the
    /// picture and the transport take its width.
    pub(crate) settings_hidden: bool,
    /// Visible fraction when the inspector overlays fullscreen video.
    pub(crate) fullscreen_inspector: Option<f32>,
    /// The stage and phase last logged, so a phase is logged once.
    log_phase: (String, String),
    show_rendered: bool,
    comparison: Mode,
    /// `--processor-render`: a Render press waiting for the first tick.
    render_queued: bool,
    render_elapsed: Duration,
    preview_count: u64,
    changed_count: u64,
    /// The frame the running render was asked for, and the worker's context
    /// progress (frames decoded, frames to decode): the amber marks.
    pending: Option<f64>,
    progress: Option<(usize, usize)>,
    busy_since: Instant,
    /// The total bar's high-water mark for the running render: a stage
    /// restarting its count never moves the bar backwards.
    render_floor: std::cell::Cell<f32>,
    playback: bool,
    editing: Option<(usize, String)>,
    scroll: f32,
    dragging: Option<usize>,
    card_drag: Option<CardDrag>,
    card_slides: BTreeMap<String, CardSlide>,
    preset: usize,
    text_cursor: crate::text_edit::Cursor,
    /// Every Render press still holding frames, oldest first (the pane
    /// lists them newest first); `rendering` is the one in flight and
    /// `current` the one on screen, ringed in the pane.
    renders: Vec<Render>,
    disk: preview_disk::Cache,
    next_render: u64,
    rendering: u64,
    /// `frames_key` as it stood when that render was submitted: where its
    /// frames belong, whatever the page shows by the time they arrive.
    render_key: String,
    /// The job the worker has, and the ones waiting, next one LAST: a new
    /// press runs at once and the render it interrupts waits here, so the
    /// newest always goes first.
    running: Option<Job>,
    queue: Vec<Job>,
    current: Option<u64>,
    renders_scroll: f32,
    /// The picked `LENGTHS` entry, and whether a multi-frame render plays
    /// in a loop (switched on by rendering one).
    length: usize,
    loop_preview: bool,
    /// Output frames the running render should deliver: 1 for a frame, 0
    /// when unknown (a segment runs to its end or the cache limit).
    expected: usize,
    /// A finished or reopened multi-frame render: the app seeks here and plays.
    autoplay: Option<f64>,
    /// Snapshot thumbnails for the renderer's atlas, drained by the app.
    pub(crate) thumb_uploads: Vec<ThumbUpload>,
}
impl Default for Panel {
    fn default() -> Self {
        Self {
            input_owner:usize::MAX, declarations: BTreeMap::new(), inputs: Default::default(), source_bindings: BTreeMap::new(), sidecar_seeded: Default::default(), editor_request: None, editor_autodetect:false, editor_paint:false, active_editor:None, editor_bar:false,
            preset_dir: None,
            user_presets: BTreeMap::new(),
            preset_name: None,
            dropdown: None,
            registry: Arc::new(Mutex::new(Registry::default())),
            open: false,
            descriptors: vec![],
            descriptions: BTreeMap::new(),
            build_statuses: BTreeMap::new(),
            selected: 0,
            saved: vec![],
            selected_presets: BTreeMap::new(),
            enabled: vec![],
            added: vec![],
            picker: None,
            picker_applied: false,
            switch_slides: vec![],
            supported: vec![],
            capabilities: vec![],
            categories: vec![],
            scales: vec![],
            cursor: (-1.0, -1.0),
            detail_fold: Default::default(),
            seek: None,
            toggle_play: false,
            time: 0.0,
            segment_start: 0.0,
            timeline_revision: 0,
            keeps: Vec::new(),
            duration: 1.0,
            fps: 24.0,
            source: 0,
            source_dims: [16, 9],
            source_status: ClipStatus::Unmodified,
            list_scroll: 0.0,
            filter: picker::CatalogFilter::All,
            starred: Default::default(),
            scrubbing: false,
            filename: String::new(),
            source_codec: String::new(),
            fields: vec![],
            settings: json!({}),
            worker: None,
            rate: 24.0,
            retimed: false,
            rate_key: String::new(),
            budget: DEFAULT_PREVIEW_BYTES,
            generation: 0,
            cancel: Cancellation::default(),
            pending_preview: None,
            context: None,
            frames: vec![],
            frames_key: String::new(),
            stash: vec![],
            status: String::new(),
            busy: false,
            feedback: None,
            render_result: None,
            render_error: None,
            log: RenderLog::default(),
            log_held: false,
            bar: Default::default(),
            view: (1., (0.5, 0.5)),
            settings_hidden: false,
            fullscreen_inspector: None,
            log_phase: Default::default(),
            show_rendered: true,
            comparison: Mode::Overlay,
            render_queued: false,
            render_elapsed: Duration::ZERO,
            preview_count: 0,
            changed_count: 0,
            pending: None,
            progress: None,
            busy_since: Instant::now(),
            render_floor: std::cell::Cell::new(0.0),
            playback: true,
            editing: None,
            scroll: 0.0,
            dragging: None,
            card_drag: None,
            card_slides: BTreeMap::new(),
            preset: usize::MAX,
            text_cursor: Default::default(),
            renders: vec![],
            disk: Default::default(),
            next_render: 1,
            rendering: 0,
            render_key: String::new(),
            running: None,
            queue: Vec::new(),
            current: None,
            renders_scroll: 0.0,
            length: 0,
            loop_preview: true,
            expected: 1,
            autoplay: None,
            thumb_uploads: vec![],
        }
    }
}
impl Panel {
    #[cfg(test)]
    pub fn new(registry: Registry) -> Self {
        Self::with_shared_registry(Arc::new(Mutex::new(registry)))
    }

    pub fn with_shared_registry(registry: Arc<Mutex<Registry>>) -> Self {
        let mut panel = Self::from_registry(registry, crate::processor_presets::directory(), true);
        if !cfg!(test) {
            panel.disk.root = preview_disk::directory();
        }
        panel
    }
    #[cfg(test)]
    fn with_presets(registry: Registry, preset_dir: Option<std::path::PathBuf>) -> Self {
        Self::from_registry(Arc::new(Mutex::new(registry)), preset_dir, true)
    }

    fn from_registry(shared: Arc<Mutex<Registry>>, preset_dir: Option<std::path::PathBuf>, preview: bool) -> Self {
        let registry = shared.lock().unwrap();
        let mut descriptors = registry.descriptors();
        let mut user_presets=BTreeMap::new();
        if let Some(root)=&preset_dir {for d in &mut descriptors {
            let (presets,errors)=crate::processor_presets::load(root,&d.id);
            for error in errors {log::warn!("Preset skipped: {error}");}
            for (path,preset) in presets {let id=format!("user:{}",path.display());user_presets.insert(id.clone(),path);d.presets.push(abner_processor_api::Preset{id,name:preset.name,description:preset.description,settings:preset.settings});}
        }}
        let capabilities = descriptors
            .iter()
            .map(|d| registry.get(&d.id).unwrap().capabilities())
            .collect();
        let categories = descriptors
            .iter()
            .map(|d| {
                let mut c = registry.get(&d.id).unwrap().categories();
                c.sort();
                c.dedup();
                c
            })
            .collect();
        let supported = descriptors
            .iter()
            .map(|d| {
                registry.get(&d.id).is_ok_and(|f| {
                    let c = f.capabilities();
                    f.supports_preview()
                        && matches!(c.role, Role::Processor)
                        && !matches!(c.input, InputRequirement::WholeClip)
                })
            })
            .collect();
        let saved = descriptors
            .iter()
            .map(|d| defaults(&fields(&d.settings_schema)))
            .collect();
        // Plugins start bypassed: running one is always the user's choice.
        let enabled = vec![false; descriptors.len()];
        let declarations=descriptors.iter().map(|d|(d.id.clone(),registry.get(&d.id).unwrap().spatial_inputs())).collect();
        let scales: Vec<Vec<ScaleOption>> = descriptors.iter().map(|d| registry.get(&d.id).unwrap().scales()).collect();
        let descriptions = descriptors.iter().filter_map(|d| {
            let description = registry.get(&d.id).ok()?.description().trim();
            (!description.is_empty()).then(|| (d.id.clone(), description.to_owned()))
        }).collect();
        let build_statuses = descriptors.iter().filter_map(|d| {
            let status = registry.get(&d.id).ok()?.build_status()?.trim();
            (!status.is_empty()).then(|| (d.id.clone(), status.to_owned()))
        }).collect();
        drop(registry);
        let registry = shared;
        let worker = (preview && !descriptors.is_empty()).then(|| Worker::new(registry.clone()));
        let mut s = Self::default();
        s.preset_dir = preset_dir;
        s.user_presets = user_presets;
        s.declarations = declarations;
        s.registry = registry;
        s.descriptors = descriptors;
        s.descriptions = descriptions;
        s.build_statuses = build_statuses;
        s.saved = saved;
        s.enabled = enabled;
        s.added = vec![false; s.descriptors.len()];
        s.switch_slides = vec![None; s.descriptors.len()];
        s.supported = supported;
        s.capabilities = capabilities;
        s.categories = categories;
        s.scales = scales;
        s.worker = worker;
        s.select(0);
        s.editor_request = None;
        s
    }
    pub(crate) fn segment_picker(&self, pipeline: Option<&crate::spatial::ClipPipeline>) -> Result<Self, String> {
        let mut panel = Self::from_registry(self.registry.clone(), self.preset_dir.clone(), false);
        if let Some(p) = pipeline { panel.selected_presets = p.presets.clone(); }
        for (position, (id, settings)) in pipeline.into_iter().flat_map(|p| &p.stages).enumerate() {
            let from = panel.descriptors.iter().position(|d| &d.id == id)
                .ok_or_else(|| format!("Processor unavailable: {id}"))?;
            panel.shift_processor(from, position);
            panel.added[position] = true;
            panel.enabled[position] = true;
            panel.saved[position] = settings.clone();
        }
        panel.select(0);
        panel.open_picker();
        Ok(panel)
    }

    fn select(&mut self, index: usize) {
        if self.descriptors.is_empty() {
            return;
        }
        self.card_drag = None;
        self.card_slides.clear();
        self.dragging = None;
        self.dropdown = None;
        self.selected = index;
        let descriptor = &self.descriptors[index];
        let presets = self.picker.as_ref().map_or(&self.selected_presets, |p| &p.presets);
        self.preset = presets.get(&descriptor.id)
            .and_then(|id| descriptor.presets.iter().position(|p| &p.id == id)).unwrap_or(usize::MAX);
        self.preset_name = None;
        self.fields = fields(&self.descriptors[index].settings_schema);
        // Keep discovery overrides available to presets/CLI, but out of the UI.
        let schema = &self.descriptors[index].settings_schema;
        self.fields.retain(|f| !matches!(schema["properties"][&f.key]["format"].as_str(), Some("file-path" | "directory-path")));
        if self.picker.is_none() && let Some(inputs)=self.declarations.get(&self.descriptors[index].id) {
            use abner_processor_api::SpatialInputKind as K;
            for d in inputs {
                let tools: &[bool]=match d.kind {K::Image|K::Region=>&[true],K::Mask=>&[false],K::MaskedImage=>&[true,false]};
                for &crop in tools {
                    self.fields.push(Field { key:format!("__spatial_{}_{}",d.key,crop), title:if d.kind==K::Region {"Search Area (Crop)".into()} else if !crop {"Removal (Mask)".into()} else {format!("{} (Crop)",d.title)},
                        kind:Kind::Spatial{key:d.key.clone(),crop},default:None,required:d.required,
                        description:Some(if d.kind==K::Region {"Limit processing to this region while keeping the full frame."} else if crop {"Choose the portion of the image this processor receives."} else {"Paint the pixels this processor should treat as masked."}.into()) });
                }
            }
        }
        self.fields.sort_by_key(|f| match f.kind {
            Kind::Spatial { crop:false, .. } if f.required => 0,
            Kind::Spatial { crop:false, .. } => 1,
            Kind::Spatial { .. } => 2,
            _ => 3,
        });
        if let Some(field) = downsize_field(self.scales.get(index).map_or(&[][..], Vec::as_slice)) {
            let position = self.fields.iter().take_while(|f| matches!(f.kind, Kind::Spatial { .. })).count();
            self.fields.insert(position, field);
        }
        self.settings = self.saved[index].clone();
        if self.fields.iter().any(|f| f.key == DOWNSIZE_KEY) && self.settings.get(DOWNSIZE_KEY).is_none() {
            self.settings[DOWNSIZE_KEY] = json!(1);
        }
        self.scroll = 0.0;
        self.editing = None;
        self.changed();
    }
    /// Apply the configured preview budget; the next render uses it.
    pub fn set_budget(&mut self, bytes: usize) {
        self.budget = bytes.max(1);
    }
    /// The chain, its settings, the inputs or the source changed. A render
    /// in flight is NOT cancelled: it owns a snapshot of what it was asked
    /// for, and its frames land under that chain's key (`render_key`). Only
    /// Cancel, deleting it, or another Render press stops it.
    fn changed(&mut self) {
        if self.picker.is_some() { return; }
        if !self.busy {
            self.feedback = None;
            self.render_result = None;
            self.render_error = None;
            self.preview_count = 0;
            self.changed_count = 0;
            self.render_elapsed = Duration::ZERO;
        }
        self.pending_preview = None;
        if let Some(saved) = self.saved.get_mut(self.selected) {
            *saved = self.settings.clone();
        }
        let key = self.chain_key();
        let old = std::mem::replace(&mut self.frames_key, key.clone());
        let frames = std::mem::take(&mut self.frames);
        if old != key {
            self.current = None;
            if !frames.is_empty() {
                self.stash.retain(|(k, _)| *k != old);
                self.stash.push((old, frames));
            }
            if let Some(at) = self.stash.iter().position(|(k, _)| *k == key) {
                self.frames = self.stash.remove(at).1;
            }
        } else {
            self.frames = frames;
        }
        Self::trim_stash(&mut self.stash, Self::frame_bytes(&self.frames), self.budget);
        if self.busy {
            return;
        }
        self.status = if !self.added.iter().any(|v| *v) {
            "Add a processor to start.".into()
        } else if self.frames.is_empty() {
            "Render the current frame to inspect the enabled chain.".into()
        } else {
            format!("{} rendered frames kept for this chain", self.frames.len())
        };
    }
    /// Stop the render in flight and leave the page: the clips are gone.
    pub(crate) fn abandon(&mut self) {
        self.queue.clear();
        if self.busy {
            self.cancel_preview();
        }
        self.release_sessions();
        self.close();
    }
    /// Let go of the processor sessions the preview keeps between renders
    /// (a loaded model, say): an export is about to create its own.
    pub(crate) fn release_sessions(&self) {
        if let Some(worker) = &self.worker {
            worker.release();
        }
    }
    /// Everything a render's pixels depend on: the previewed chain with its
    /// settings, the spatial inputs and crops, and the source and its edits.
    fn chain_key(&self) -> String {
        let bindings: Vec<_> = self.inputs.bindings.iter().flat_map(|(stage, b)| {
            b.iter().map(move |(k, v)| (stage, k, v.dimensions, v.crop, v.revision,
                v.mask.as_ref().map(|m| Arc::as_ptr(m) as usize)))
        }).collect();
        // A reloaded plugin library renders with new code: earlier renders of
        // the same chain no longer stand for it. Unchanged until a reload, so
        // keys kept on disk from earlier runs still match.
        let plugins = match abner_dylib_plugins::generation() { 0 => String::new(), g => format!("|plugins {g}") };
        format!("{}|{bindings:?}|{:?}|{:?}|{}{plugins}",
            serde_json::to_string(&self.chain()).unwrap_or_default(),
            self.inputs.crops, self.context, self.input_owner)
    }
    fn frame_bytes(frames: &[Preview]) -> usize {
        frames.iter().map(|f| f.after.len()).sum()
    }
    /// Drop the oldest stashed chains until they, the live frames and
    /// `extra` more bytes fit the preview budget.
    fn trim_stash(stash: &mut Vec<(String, Vec<Preview>)>, live: usize, budget: usize) {
        while !stash.is_empty()
            && live + stash.iter().map(|(_, f)| Self::frame_bytes(f)).sum::<usize>() > budget
        {
            stash.remove(0);
        }
    }
    fn toggle(&mut self) {
        self.cancel_picker();
        self.card_drag = None;
        self.card_slides.clear();
        self.dragging = None;
        self.dropdown = None;
        self.open = !self.open;
        if self.open {
            self.changed();
        } else {
            // Leaving the page keeps a render in flight; `tick` goes on
            // collecting its frames.
            self.editing = None;
            self.preset_name = None;
            self.pending_preview = None;
        }
    }
    pub fn start(&mut self, id: &str, settings: Value) -> Result<(), String> {
        let index = self
            .descriptors
            .iter()
            .position(|d| d.id == id)
            .ok_or_else(|| format!("Processor not registered: {id}"))?;
        if !settings.is_object() {
            return Err("Processor settings must be an object".into());
        }
        self.select(index);
        // Naming it on the command line is the opt-in.
        self.enabled[index] = true;
        self.added[index] = true;
        for (k, v) in settings.as_object().unwrap() {
            self.settings[k] = v.clone();
        }
        self.open = true;
        self.changed();
        Ok(())
    }
    /// The frame's layout of the focused field; true when a waiting press
    /// moved the caret and another frame should show it.
    pub(crate) fn text_layout(&mut self, layout: crate::text_edit::FieldLayout) -> bool {
        self.text_cursor.layout(layout) && self.editing_text()
    }
    pub(crate) fn next_blink(&self) -> Instant { self.text_cursor.next_blink() }
    pub(crate) fn editing_text(&self) -> bool {
        self.open && (self.preset_name.is_some() || self.editing.is_some() || self.search_focused())
    }
    pub(crate) fn edit_text(&mut self, edit: crate::text_edit::Edit) -> bool {
        if !self.editing_text() { return false; }
        if matches!(edit, crate::text_edit::Edit::Paste) {
            if let Some(text) = crate::open::paste_text() { self.text_input(&text); }
        } else {
            let value = if self.search_focused() { &mut self.picker.as_mut().unwrap().search } else { self.preset_name.as_mut().or_else(|| self.editing.as_mut().map(|(_, value)| value)).unwrap() };
            // Copy and Cut put the selection on the pasteboard first.
            if let (crate::text_edit::Edit::Copy | crate::text_edit::Edit::Cut, Some(text)) = (edit, self.text_cursor.selected(value)) { crate::open::copy_text(text); }
            self.text_cursor.apply(value, edit);
            if self.search_focused() { self.search_changed(); }
        }
        true
    }
    pub fn text_input(&mut self, text: &str) -> bool {
        if !self.editing_text() { return false; }
        let (value, max_bytes) = if self.search_focused() {
            (&mut self.picker.as_mut().unwrap().search, 256)
        } else if let Some(value) = &mut self.preset_name {
            (value, 160)
        } else {
            (&mut self.editing.as_mut().unwrap().1, usize::MAX)
        };
        let filtered: String = text.chars().filter(|c| !c.is_control()).collect();
        self.text_cursor.insert(value, &filtered, max_bytes);
        if self.search_focused() { self.search_changed(); }
        true
    }
    /// The transport's length: the timeline's output.
    fn out_duration(&self) -> f64 {
        crate::cut::output_duration(&self.keeps, self.duration)
    }
    /// Where source time `pts` sits on the transport, 0..1.
    fn out_fraction(&self, pts: f64) -> f32 {
        (crate::cut::output_time(&self.keeps, pts) / self.out_duration().max(0.001)).clamp(0.0, 1.0) as f32
    }
    /// `t` on the output frame grid, moved off removed material: forward to
    /// the next kept frame, or back to the last one before the cut.
    fn kept_time(&self, t: f64, forward: bool) -> f64 {
        let r = self.rate;
        let grid = |t: f64| (t * r + 0.1).floor() / r;
        let last = ((self.duration * r).ceil() - 1.0).max(0.0) / r;
        let t = grid(t).clamp(0.0, last);
        if self.keeps.is_empty() || self.keeps.iter().any(|&(a, b)| t >= a - 1e-6 && t < b - 1e-6) { return t; }
        // The first grid frame at or after a range's start, the last before its end.
        let first = |a: f64| ((a * r - 1e-6).ceil() / r).min(last);
        let end = |b: f64| (((b * r - 1e-6).ceil() - 1.0).max(0.0) / r).min(last);
        let next = self.keeps.iter().find(|k| k.0 > t - 1e-6).map(|k| first(k.0));
        let prev = self.keeps.iter().rev().find(|k| k.1 <= t + 1e-6).map(|k| end(k.1));
        if forward { next.or(prev) } else { prev.or(next) }.unwrap_or(t)
    }
    fn pointer_time(&self, x: f32, timeline: RectPx) -> f64 {
        let out = ((x - timeline.x) / timeline.w).clamp(0.0, 1.0) as f64 * self.out_duration();
        if self.keeps.is_empty() {
            return (out * self.rate).floor().min((self.duration * self.rate).ceil() - 1.0).max(0.0) / self.rate;
        }
        self.kept_time(crate::cut::source_time(&self.keeps, out), true)
    }
    /// Markers select their exact cached timestamp; the rest of the track
    /// seeks on the output frame grid, never the container's keyframe grid.
    fn timeline_time(&self, x: f32, timeline: RectPx) -> f64 {
        self.viewing_frames().iter()
            .map(|f| (f, (timeline.x + timeline.w * self.out_fraction(f.pts) - x).abs()))
            .filter(|(_, distance)| *distance <= 4.0)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map_or_else(|| self.pointer_time(x, timeline), |(f, _)| f.pts)
    }

    pub(crate) fn dropdown_open(&self) -> bool {
        self.open && self.dropdown.is_some()
    }

    pub(crate) fn pointer_left(&mut self) {
        self.cursor = (-1., -1.);
        self.bar_pointer_left();
    }

    fn hovered(&self, rect: RectPx) -> bool {
        !self.dropdown_open() && hit(rect, self.cursor.0, self.cursor.1)
    }

    pub fn pointer(&mut self, x: f32, y: f32, viewport: PageViewport) -> bool {
        let vp = viewport.size;
        if !self.open {
            return false;
        }
        self.cursor = (x, y);
        if let Some(bounds) = self.dropdown_bounds(vp) {
            let menu = self.dropdown.as_mut().unwrap();
            if let Some(row) = menu.row_at(bounds, x, y) { menu.focus = row; }
            return true;
        }
        if self.editing_text() && self.text_cursor.drag(x) {
            return true;
        }
        if let Some(mut drag) = self.card_drag {
            drag.active |= (x - drag.origin.0).hypot(y - drag.origin.1) >= 4.0;
            drag.viewport = viewport;
            let list = self.list(viewport);
            let target = if drag.active && hit(list, x, y) {
                let visible = self.visible();
                let slot = visible.iter().position(|&i| {
                    let card = self.card(i, viewport);
                    y < card.y + card.h / 2.0
                }).unwrap_or(visible.len());
                let boundary = visible.get(slot).copied()
                    .unwrap_or_else(|| visible.last().map_or(0, |i| i + 1));
                let to = boundary - usize::from(boundary > self.selected);
                Some(to)
            } else { None };
            let changed = drag.target != target;
            drag.target = target;
            self.card_drag = Some(drag);
            if changed { self.animate_card_gap(Instant::now()); }
            return true;
        }
        if self.scrubbing {
            let t = if self.bar.scrubbing { self.fullscreen_bar_rect(vp) } else { self.timeline(viewport) };
            self.seek = Some(self.timeline_time(x, t));
            return true;
        }
        if let Some(i) = self.dragging {
            let row = self.row(i, vp);
            let f = &self.fields[i];
            if let Kind::Number { min, max, integer } = f.kind {
                let value = numeric(min, max, integer, self.slider_fraction(row, x));
                if self.settings[&f.key] != value {
                    self.settings[&f.key] = value;
                    self.changed();
                }
            }
            return true;
        }
        self.modal_open() || hit(Self::bounds(vp), x, y)
    }
    pub(crate) fn scrubbing(&self) -> bool { self.open && self.scrubbing }
    pub fn release(&mut self) -> bool {
        self.text_cursor.release();
        if self.card_drag.is_some() {
            self.finish_card_drag(true);
            return true;
        }
        let scrub = std::mem::take(&mut self.scrubbing);
        self.bar.scrubbing = false;
        self.dragging.take().is_some() || scrub
    }
    pub fn close(&mut self) {
        if self.open {
            self.toggle();
        }
    }
    /// Keep redraws hot only while work or a visible UI transition is running.
    pub fn animating(&self) -> bool {
        self.busy || self.open && (self.autoplay.is_some() || self.bar_animating()
            || self.card_slides.values().any(|s| s.at.elapsed().as_secs_f32() < CARD_SLIDE_S)
            || self.switch_slides.iter().flatten().any(|s| s.at.elapsed().as_secs_f32() < SWITCH_SLIDE_S)
            || self.detail_fold.animating())
    }
    fn switch_position(&self, index: usize, now: Instant) -> f32 {
        self.switch_slides[index].map_or(f32::from(self.enabled[index]), |s| s.position(self.enabled[index], now))
    }
    fn toggle_enabled(&mut self, index: usize) {
        self.added[index] = true;
        let now = Instant::now();
        let from = self.switch_position(index, now);
        self.enabled[index] = !self.enabled[index];
        self.switch_slides[index] = Some(SwitchSlide { from, at: now });
        self.changed();
    }
    pub fn enter(&mut self) {
        self.open = true;
    }
    pub(crate) fn input_owner(&mut self,id:usize) {
        if self.input_owner!=id {
            self.source_bindings.insert(self.input_owner,std::mem::take(&mut self.inputs.bindings));
            self.inputs.bindings=self.source_bindings.remove(&id).unwrap_or_default();self.input_owner=id;
            self.renders_scroll=0.;
            self.current=None;
            self.changed();
        }
    }
    pub(crate) fn job_inputs(&self)->crate::spatial::JobInputs {self.inputs.clone()}
    /// A restored pipeline (`App::apply_pipeline`): exactly these stages, in
    /// this order, enabled with these settings, and their masks for the
    /// current input owner. Returns the stage ids this registry lacks.
    pub(crate) fn restore_chain(&mut self, chain: &[(String, Value)],
        bindings: abner_processor_api::ChainBindings) -> Vec<String> {
        self.saved[self.selected] = self.settings.clone();
        self.added.fill(false);
        self.enabled.fill(false);
        self.reorder(&chain.iter().map(|s| s.0.clone()).collect::<Vec<_>>());
        let mut missing = Vec::new();
        let mut first = None;
        for (id, settings) in chain {
            let Some(i) = self.descriptors.iter().position(|d| d.id == *id) else {
                missing.push(id.clone());
                continue;
            };
            first.get_or_insert(i);
            self.added[i] = true;
            self.enabled[i] = true;
            self.switch_slides[i] = None;
            self.saved[i] = settings.clone();
        }
        let at = first.unwrap_or(self.selected);
        if !self.visible().contains(&at) {
            self.filter = picker::CatalogFilter::All;
            self.list_scroll = 0.0;
        }
        self.select(at);
        self.inputs.bindings = bindings;
        self.current = None;
        self.changed();
        missing
    }
    pub(crate) fn set_crops(&mut self,crops:Vec<crate::spatial::ClipCrop>) {
        if self.inputs.crops!=crops {self.inputs.crops=crops;self.changed();}
    }
    /// Focus the stage with this ID, as a click on its card does.
    pub(crate) fn focus_id(&mut self, id: &str) {
        if let Some(i) = self.descriptors.iter().position(|d| d.id == id) && i != self.selected { self.select(i); }
    }
    pub(crate) fn name_of(&self, id: &str) -> Option<&str> {
        self.descriptors.iter().find(|d| d.id == id).map(|d| d.name.as_str())
    }
    /// The bar under the picture, which the in-place mask editor takes over.
    pub(crate) fn tool_bar(&self, viewport: PageViewport) -> ButtonBar { self.canvas_layout(viewport).button_bar.unwrap() }
    /// The settings column, which becomes the mask inspector while painting.
    pub(crate) fn side_rect(&self, vp: (f32, f32)) -> RectPx {
        let w = self.right(vp);
        let visible = self.fullscreen_inspector.map_or(w, |slide| (w * crate::app::slide_ease(slide)).round());
        RectPx { x: vp.0 - visible, y: HEADER_H, w, h: (Self::bottom(vp) - HEADER_H).max(0.) }
    }
    pub(crate) fn rail_rect(&self, viewport: PageViewport) -> RectPx {
        let vp = viewport.size;
        RectPx { x: 0., y: HEADER_H, w: viewport.sidebar_width, h: (Self::bottom(vp) - HEADER_H).max(0.) }
    }
    pub(crate) fn focused_id(&self) -> Option<&str> {
        self.descriptors.get(self.selected).map(|d| d.id.as_str())
    }
    pub(crate) fn processing_region(&self, id: &str) -> Option<[usize; 4]> {
        self.declarations.get(id)?.iter()
            .filter(|d| d.kind == abner_processor_api::SpatialInputKind::Region)
            .find_map(|d| self.binding(id, &d.key)?.crop)
    }
    /// Mask inputs of the stages in the strip that have no mask yet and were
    /// never offered the sidecar for the current owner: `(stage, key)`.
    pub(crate) fn unseeded_masks(&self) -> Vec<(String, String)> {
        use abner_processor_api::SpatialInputKind as K;
        self.descriptors.iter().enumerate().filter(|(i, _)| self.added.get(*i).copied().unwrap_or(false))
            .flat_map(|(_, d)| self.declarations.get(&d.id).into_iter().flatten()
                .filter(|s| matches!(s.kind, K::Mask | K::MaskedImage))
                .map(move |s| (d.id.clone(), s.key.clone())))
            .filter(|(id, key)| !self.sidecar_seeded.contains(&(self.input_owner, id.clone(), key.clone())))
            .collect()
    }
    /// Give each of `unseeded_masks` the source's sidecar mask (`None`: there
    /// is none, so they keep whatever they have), and mark them offered.
    pub(crate) fn seed_masks(&mut self, inputs: Vec<(String, String)>,
        sidecar: Option<(Arc<Vec<u8>>, [usize; 2])>) {
        for (id, key) in inputs {
            self.sidecar_seeded.insert((self.input_owner, id.clone(), key.clone()));
            let Some((mask, dimensions)) = sidecar.clone() else { continue };
            let mut b = self.binding(&id, &key).unwrap_or_default();
            if b.mask.is_some() { continue }
            b.mask = Some(mask);
            b.dimensions = dimensions;
            b.revision += 1;
            self.set_binding(id, key, b);
        }
    }
    pub(crate) fn binding(&self,id:&str,key:&str)->Option<abner_processor_api::SpatialBinding> {self.inputs.bindings.get(id)?.get(key).cloned()}
    pub(crate) fn set_binding(&mut self,id:String,key:String,b:abner_processor_api::SpatialBinding) {
        self.inputs.bindings.entry(id).or_default().insert(key,b);self.changed();
    }
    pub fn source(&mut self, slot: usize, dims: [u32; 2], playing: bool) {

        self.source = slot;
        self.source_dims = dims;
        self.playback = playing;
    }
    pub fn take_seek(&mut self) -> Option<f64> {
        self.seek.take()
    }
    fn request_segment(&mut self) {
        self.queue_preview(0, "segment");
        self.seek = Some(self.segment_start);
    }
    /// Render once the first tick has bound the clip: binding it resets
    /// the panel, which would drop a request made before.
    pub(crate) fn render_frame(&mut self) {
        self.render_queued = true;
    }
    fn request_preview(&mut self) {
        self.queue_preview(self.span_frames(), LENGTHS[self.length].1);
    }
    fn activate_preview(&mut self) {
        if self.busy { self.cancel_preview(); }
        else if self.modifies_video() { self.request_preview(); }
    }
    fn queue_preview(&mut self, span: usize, what: &'static str) {
        if self.picker.is_some() { return; }
        self.log.shown = true;
        self.pending_preview = Some((span, what));
        self.toggle_play = self.playback;
        self.show_rendered = true;
        if !self.busy {
            self.feedback = None;
            self.render_result = None;
            self.render_error = None;
            self.preview_count = 0;
            self.changed_count = 0;
            self.status = "Preparing render…".into();
        }
    }
    /// Take the worker from the render in flight, which goes back on the
    /// queue to run again from its start once the newer ones are done.
    fn preempt(&mut self) {
        if !self.busy {
            return;
        }
        self.cancel.cancel();
        if let Some(w) = &self.worker {
            w.cancel();
        }
        self.generation += 1;
        self.busy = false;
        self.queue.extend(self.running.take());
    }
    fn start_job(&mut self, job: Job) {
        let Some(worker) = &self.worker else { return };
        self.log_held = false;
        self.cancel = Cancellation::default();
        // A fresh generation per submission: what an interrupted or
        // cancelled run still sends is never taken for this one.
        self.generation += 1;
        worker.submit(Request {
            inputs: job.inputs.clone(),
            generation: self.generation,
            chain: job.chain.clone(),
            target: job.target,
            info: job.info.clone(),
            start: job.start,
            end: job.end,
            cancel: self.cancel.clone(),
            budget: self.budget,
        }, self.renders.iter().find(|r| r.id == job.id && r.archive.is_some()).cloned());
        self.busy = true;
        self.busy_since = Instant::now();
        self.render_floor.set(0.0);
        self.rendering = job.id;
        self.render_key = job.key.clone();
        self.pending = Some(job.at);
        self.expected = job.expected;
        self.progress = None;
        self.feedback = None;
        self.render_result = None;
        self.render_error = None;
        self.preview_count = 0;
        self.changed_count = 0;
        self.status = job.status.clone();
        self.log_phase = Default::default();
        self.log.scroll = 0.0;
        self.log_push(LogKind::Start, job.status.trim_end_matches('…'));
        self.running = Some(job);
    }
    fn cancel_preview(&mut self) {
        self.cancel.cancel();
        if let Some(worker) = &self.worker {
            worker.cancel();
            worker.mailbox.0.lock().unwrap().pending = None;
        }
        self.generation += 1;
        self.pending_preview = None;
        self.busy = false;
        self.running = None;
        self.pending = None;
        self.progress = None;
        self.feedback = None;
        self.render_elapsed = self.busy_since.elapsed();
        if let Some(render) = self.renders.iter_mut().find(|r| r.id == self.rendering) {
            render.elapsed = Some(self.render_elapsed);
        }
        self.render_result = Some(false);
        self.render_error = None;
        self.status = "Frame preview cancelled".into();
        self.log_push(LogKind::Info, "Cancelled");
    }
    /// One frame back or forward on the chain's OUTPUT grid (the source's
    /// unless a stage retimes), clamped to the clip.
    fn step(&mut self, dir: i32) {
        let r = self.rate;
        let n = (self.time * r + 0.1).floor() + dir as f64;
        let t = (n / r).clamp(0.0, (self.duration - 1.0 / r).max(0.0));
        self.seek = Some(if self.keeps.is_empty() { t } else { self.kept_time(t, dir >= 0) });
    }
    /// The source frame the original shows at output time `t`: the latest
    /// one at or before it.
    fn source_frame(&self, t: f64) -> f64 {
        (t * self.fps + 0.1 * self.fps / self.rate).floor().max(0.0) / self.fps
    }
    /// Where the app seeks its players for output time `t`: half a source
    /// frame before `source_frame`, so the exact seek ("first frame at or
    /// after") lands on it whatever the pts rounding.
    pub fn source_seek(&self, t: f64) -> f64 {
        (self.source_frame(t) - 0.5 / self.fps).max(0.0)
    }
    /// A history selection can outlive changes to spatial inputs. Review its
    /// retained pixels without relabelling them as output of the current inputs.
    fn viewing_frames(&self) -> &[Preview] {
        if let Some(id) = self.current
            && !self.frames.iter().any(|f| f.render == id)
            && let Some((_, frames)) = self.stash.iter().find(|(_, frames)| frames.iter().any(|f| f.render == id))
        {
            return frames;
        }
        &self.frames
    }
    /// The rendered frame on screen at the playhead: the output frame whose
    /// span holds it (a tenth of a frame early, so grid rounding can't fall
    /// into the previous frame's span).
    fn shown(&self) -> Option<&Preview> {
        let lead = 0.1 / self.rate;
        let frames = self.viewing_frames();
        let covers = |f: &&Preview| f.pts - lead <= self.time && self.time < f.pts + f.duration - lead;
        frames.iter().rev().filter(covers).find(|f| Some(f.render) == self.current)
            .or_else(|| frames.iter().rev().find(covers))
    }
    fn jump(&mut self, next: bool) {
        let tolerance = 0.5 / self.rate.max(1.0);
        let spans = self.spans();
        self.seek = if next {
            spans.iter().find(|s| s.1 > self.time + tolerance)
        } else {
            spans.iter().rev().find(|s| s.1 < self.time - tolerance)
        }
        .map(|s| s.1);
    }
    /// The rendered stretches on the seekbar, one per render: its id, first
    /// frame's time and last frame's end.
    fn spans(&self) -> Vec<(u64, f64, f64)> {
        let mut out: Vec<(u64, f64, f64)> = Vec::new();
        for f in self.viewing_frames() {
            match out.iter_mut().find(|(id, _, _)| *id == f.render) {
                Some((_, _, end)) => *end = f.pts + f.duration,
                _ => out.push((f.render, f.pts, f.pts + f.duration)),
            }
        }
        out
    }
    /// Source frames one Render press covers at the picked length.
    fn span_frames(&self) -> usize {
        let (_, _, frames, seconds) = LENGTHS[self.length];
        if seconds > 0 { (seconds as f64 * self.fps).round().max(1.0) as usize } else { frames as usize }
    }
    /// Where playback wraps while Loop is on: the render on screen, when it
    /// has more than one frame. The end stops a tenth of a frame short, as
    /// `shown` does, so the wrap never shows the source for a tick.
    pub(crate) fn loop_range(&self) -> Option<(f64, f64)> {
        if !self.open || !self.loop_preview {
            return None;
        }
        let id = self.current?;
        if self.viewing_frames().iter().filter(|f| f.render == id).count() < 2 {
            return None;
        }
        let (_, a, b) = self.spans().into_iter().find(|s| s.0 == id)?;
        Some((a, b - 0.1 / self.rate))
    }
    pub(crate) fn take_autoplay(&mut self) -> Option<f64> {
        self.autoplay.take()
    }
    /// Record the render about to be submitted: the chain as it stands, at
    /// the playhead. The oldest render makes room once every cell is taken.
    fn begin_render(&mut self, time: f64, what: &'static str) {
        while self.renders.len() >= RENDER_THUMBS {
            // The oldest finished one; a waiting one only when all are waiting.
            let at = self.renders.iter()
                .position(|r| !self.queue.iter().any(|j| j.id == r.id)).unwrap_or(0);
            let old = self.renders.remove(at).id;
            self.queue.retain(|j| j.id != old);
            self.drop_frames(old);
        }
        let slot = (0..RENDER_THUMBS).find(|s| !self.renders.iter().any(|r| r.slot == *s)).unwrap_or(0);
        let id = self.next_render;
        self.next_render += 1;
        let names: Vec<&str> = self.descriptors.iter().enumerate().take(self.chain_focus() + 1)
            .filter(|(i, _)| self.enabled[*i]).map(|(_, d)| d.name.as_str()).collect();
        self.renders.push(Render {
            id,
            time,
            rate: self.rate,
            stages: self.descriptors.iter().enumerate().filter(|(i, _)| self.added[*i])
                .map(|(i, d)| (d.id.clone(), self.enabled[i], self.saved[i].clone())).collect(),
            presets: self.selected_presets.clone(),
            focus: self.descriptors.get(self.selected).map_or_else(String::new, |d| d.id.clone()),
            owner: self.input_owner,
            chain: names.join(" + "),
            what: what.into(),
            archive: self.disk.new_path(),
            archived_frames: 0,
            slot,
            thumbed: false,
            frames: 0,
            elapsed: None,
        });
        self.rendering = id;
        self.render_key = self.frames_key.clone();
        self.current = Some(id);
        self.renders_scroll = 0.0;
    }
    fn drop_frames(&mut self, id: u64) {
        self.frames.retain(|f| f.render != id);
        for (_, frames) in &mut self.stash {
            frames.retain(|f| f.render != id);
        }
        self.stash.retain(|(_, frames)| !frames.is_empty());
    }
    /// Count each render's surviving frames; one with none left (evicted
    /// from the cache) leaves the list.
    fn prune_renders(&mut self) {
        let mut counts: BTreeMap<u64, usize> = BTreeMap::new();
        for f in self.frames.iter().chain(self.stash.iter().flat_map(|(_, f)| f)) {
            *counts.entry(f.render).or_default() += 1;
        }
        let live = self.busy.then_some(self.rendering);
        let queue = &self.queue;
        self.renders.retain_mut(|r| {
            r.frames = counts.get(&r.id).copied().unwrap_or(0).max(r.archived_frames);
            r.frames > 0 || live == Some(r.id) || queue.iter().any(|j| j.id == r.id)
        });
        if let Some(id) = self.current
            && live != Some(id)
            && !counts.contains_key(&id)
        {
            self.current = None;
        }
    }
    fn delete_render(&mut self, id: u64) {
        if let Some(path) = self.renders.iter().find(|r| r.id == id && r.archived_frames > 0)
            .and_then(|r| r.archive.clone())
        {
            if let Err(e) = std::fs::remove_file(&path)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                self.status = format!("Could not delete saved preview: {e}");
                return;
            }
            for r in &mut self.renders {
                if r.archive.as_ref() == Some(&path) { r.archived_frames = 0; }
            }
        }
        if self.busy && self.rendering == id {
            self.cancel_preview();
        }
        self.queue.retain(|j| j.id != id);
        self.drop_frames(id);
        self.renders.retain(|r| r.id != id);
        if self.current == Some(id) {
            self.current = None;
        }
        self.status = "Preview deleted".into();
    }
    /// Renders of the focused source that are neither running nor queued.
    fn clearable_renders(&self) -> Vec<u64> {
        let live = self.busy.then_some(self.rendering);
        self.visible_renders()
            .filter(|r| live != Some(r.id) && !self.queue.iter().any(|j| j.id == r.id))
            .map(|r| r.id).collect()
    }
    /// The heading's Clear: every finished render of the focused source goes,
    /// saved previews included. A running or queued one stays; its bin cancels it.
    fn clear_renders(&mut self) {
        let ids = self.clearable_renders();
        for &id in &ids { self.delete_render(id); }
        // A saved preview that would not delete has left its reason in the status.
        let left = self.clearable_renders().len();
        if left == 0 && !ids.is_empty() {
            self.status = format!("Cleared {} render{}", ids.len(), if ids.len() == 1 { "" } else { "s" });
        }
    }
    /// Reveal Clear on pane hover, including its disabled state for an empty list.
    fn renders_clear(&self, viewport: PageViewport) -> Option<RectPx> {
        let (_, pane) = self.detail(viewport.size);
        let count = self.visible_renders().count();
        let r = crate::app::sidebar_clear(pane.x, pane.y + SECTION_HEAD_H / 2.0 + 2.0, pane.w, count);
        let hover_area = pane;
        (self.hovered(hover_area) && !self.modal_open() && r.y + r.h <= pane.y + pane.h).then_some(r)
    }
    /// History belongs to the focused source, just like its preview cache.
    fn visible_renders(&self) -> impl DoubleEndedIterator<Item = &Render> {
        self.renders.iter().filter(|r| r.owner == self.input_owner)
    }
    /// Put the page back where a render was made: the chain's order, which
    /// stages were on, every setting, the focused processor, the source and
    /// the playhead. Its frames come back with the chain.
    fn open_render(&mut self, id: u64) {
        if !self.load_saved_frames(id) { return; }
        let Some(r) = self.visible_renders().find(|r| r.id == id) else { return };
        let presets = r.presets.clone();
        let (stages, focus, time, rate, many) =
            (r.stages.clone(), r.focus.clone(), r.time, r.rate, r.frames > 1);
        self.added.fill(false);
        self.enabled.fill(false);
        self.reorder(&stages.iter().map(|s| s.0.clone()).collect::<Vec<_>>());
        self.selected_presets = presets;
        let now = Instant::now();
        for (stage, on, settings) in stages {
            let Some(i) = self.descriptors.iter().position(|d| d.id == stage) else { continue };
            self.added[i] = true;
            if self.enabled[i] != on {
                self.switch_slides[i] = Some(SwitchSlide { from: self.switch_position(i, now), at: now });
                self.enabled[i] = on;
            }
            self.saved[i] = settings;
        }
        let at = self.descriptors.iter().position(|d| d.id == focus).unwrap_or(self.selected);
        if !self.visible().contains(&at) {
            self.filter = picker::CatalogFilter::All;
            self.list_scroll = 0.0;
        }
        self.select(at);
        self.rate = rate;
        self.retimed = !same_rate(rational(rate), rational(self.fps));
        self.rate_key.clear();
        self.current = Some(id);
        self.autoplay = None;
        self.seek = None;
        self.show_rendered = true;
        if many && self.loop_preview && self.playback {
            self.autoplay = Some(time);
        } else {
            self.seek = Some(time);
        }
        self.status = if !self.viewing_frames().iter().any(|f| f.render == id) {
            "Settings restored · the inputs changed since this render, so render again to see it".into()
        } else {
            format!("Preview at {} restored", fmt_time(time))
        };
    }
    /// ` walks the renders pane downwards (older), ~ upwards; both wrap.
    fn cycle_render(&mut self, dir: isize) {
        let ids: Vec<_> = self.visible_renders().map(|r| r.id).collect();
        if ids.is_empty() {
            self.status = "No renders for this source yet · R renders at the playhead".into();
            return;
        }
        let n = ids.len() as isize;
        let at = self.current.and_then(|id| ids.iter().position(|r| *r == id));
        let next = match at {
            Some(i) => (i as isize - dir).rem_euclid(n),
            None if dir > 0 => n - 1,
            None => 0,
        } as usize;
        self.open_render(ids[next]);
        let row = (ids.len() - 1 - next) as f32 * RENDER_PITCH;
        let view = RAIL_INSPECTOR_H - SECTION_HEAD_H - 2. * RENDER_PAD;
        self.renders_scroll = self.renders_scroll.clamp((row + RENDER_ROW - view).max(0.0), row);
    }
    /// Put the listed processors first, in that order; the rest keep theirs.
    fn reorder(&mut self, order: &[String]) {
        let mut to: Vec<usize> = Vec::new();
        for id in order {
            if let Some(i) = self.descriptors.iter().position(|d| d.id == *id) && !to.contains(&i) {
                to.push(i);
            }
        }
        for i in 0..self.descriptors.len() {
            if !to.contains(&i) {
                to.push(i);
            }
        }
        fn permute<T>(v: &mut Vec<T>, to: &[usize]) {
            let mut old: Vec<Option<T>> = v.drain(..).map(Some).collect();
            *v = to.iter().map(|&i| old[i].take().unwrap()).collect();
        }
        permute(&mut self.descriptors, &to);
        permute(&mut self.saved, &to);
        permute(&mut self.enabled, &to);
        permute(&mut self.added, &to);
        permute(&mut self.switch_slides, &to);
        permute(&mut self.supported, &to);
        permute(&mut self.capabilities, &to);
        permute(&mut self.categories, &to);
        permute(&mut self.scales, &to);
    }
    /// Export includes every enabled stage, regardless of preview selection.
    pub fn modifies_video(&self) -> bool {
        self.enabled.iter().any(|enabled| *enabled)
    }

    /// Export runs every enabled stage in its displayed order, not just the
    /// chain up to the selected one the preview shows.
    pub(crate) fn export_setup(&self) -> (Arc<Mutex<Registry>>, Vec<(String, Value)>) {
        let chain = self.descriptors.iter().enumerate().filter(|(i, _)| self.enabled[*i])
            .map(|(i,d)| (d.id.clone(), if i == self.selected && self.picker.is_none() { self.settings.clone() } else { self.saved[i].clone() })).collect();
        (self.registry.clone(), chain)
    }

    fn chain(&self) -> Vec<(String, Value)> {
        self.descriptors
            .iter()
            .enumerate()
            .take(self.chain_focus() + 1)
            .filter(|(i, _)| self.enabled[*i])
            .map(|(i, d)| (d.id.clone(), self.saved[i].clone()))
            .collect()
    }
    /// Move the focused processor one visible row up or down the chain;
    /// rows a category filter hides keep their order relative to each other.
    #[cfg(test)]
    fn move_selected(&mut self, delta: isize) {
        if self.descriptors.is_empty() {
            return;
        }
        let visible = self.visible();
        let Some(at) = visible.iter().position(|i| *i == self.selected) else { return };
        let to = visible[at.saturating_add_signed(delta).min(visible.len() - 1)];
        self.move_selected_to(to);
    }
    fn move_selected_to(&mut self, to: usize) {
        if to == self.selected {
            return;
        }
        self.saved[self.selected] = self.settings.clone();
        self.shift_processor(self.selected, to);
        self.select(to);
    }
    fn shift_processor(&mut self, from: usize, to: usize) {
        fn shift<T>(v: &mut Vec<T>, from: usize, to: usize) {
            let item = v.remove(from);
            v.insert(to, item);
        }
        shift(&mut self.descriptors, from, to);
        shift(&mut self.saved, from, to);
        shift(&mut self.enabled, from, to);
        shift(&mut self.added, from, to);
        shift(&mut self.switch_slides, from, to);
        shift(&mut self.supported, from, to);
        shift(&mut self.capabilities, from, to);
        shift(&mut self.categories, from, to);
        shift(&mut self.scales, from, to);
    }
    /// Brings the catalog up to date with the registry after a plugin library
    /// loaded, reloaded or went (`abner_dylib_plugins::generation`). A processor
    /// already listed keeps its place, settings and chain membership and takes
    /// the new declarations; a new one joins the end of the catalog, outside the
    /// chain; one whose library went stays listed and fails when it runs, as a
    /// pipeline naming a missing processor does. Kept sessions are released so
    /// the next render creates them from the new code.
    pub(crate) fn sync_catalog(&mut self) {
        let mut fresh = Self::from_registry(self.registry.clone(), self.preset_dir.clone(), false);
        let selected = self.descriptors.get(self.selected).map(|d| d.id.clone());
        for (i, descriptor) in std::mem::take(&mut fresh.descriptors).into_iter().enumerate() {
            let at = match self.descriptors.iter().position(|d| d.id == descriptor.id) {
                Some(at) => at,
                None => {
                    self.saved.push(fresh.saved[i].clone());
                    self.enabled.push(false);
                    self.added.push(false);
                    self.switch_slides.push(None);
                    self.supported.push(false);
                    self.capabilities.push(Capabilities::default());
                    self.categories.push(Vec::new());
                    self.scales.push(Vec::new());
                    self.descriptors.push(descriptor.clone());
                    self.descriptors.len() - 1
                }
            };
            self.descriptors[at] = descriptor;
            self.supported[at] = fresh.supported[i];
            self.capabilities[at] = fresh.capabilities[i];
            self.categories[at] = fresh.categories[i].clone();
            self.scales[at] = fresh.scales[i].clone();
        }
        self.declarations.extend(std::mem::take(&mut fresh.declarations));
        self.descriptions.extend(std::mem::take(&mut fresh.descriptions));
        self.build_statuses.extend(std::mem::take(&mut fresh.build_statuses));
        self.user_presets.extend(std::mem::take(&mut fresh.user_presets));
        self.release_sessions();
        if self.worker.is_none() && !self.descriptors.is_empty() {
            self.worker = Some(Worker::new(self.registry.clone()));
        }
        let index = selected.and_then(|id| self.descriptors.iter().position(|d| d.id == id)).unwrap_or(0);
        self.select(index);
    }
    /// Descriptor indices the category filter shows, in chain order.
    fn visible(&self) -> Vec<usize> {
        (0..self.descriptors.len())
            .filter(|i| self.added[*i])
            .collect()
    }
    /// Every category some processor declares, in the API's order.
    fn chip_categories(&self) -> Vec<Category> {
        let mut all: Vec<Category> = self.categories.iter().flatten().cloned().collect();
        all.sort();
        all.dedup();
        all
    }
    fn set_filter(&mut self, filter: picker::CatalogFilter) {
        self.filter = filter;
        if let Some(p) = &mut self.picker { p.list_scroll = 0.0; }
        if let Some(&first) = self.catalog_visible().first()
            && !self.catalog_visible().contains(&self.selected)
        {
            self.pick_candidate(first);
        }
    }
    pub fn key(&mut self, key: Key) -> bool {
        if let Some(menu) = &mut self.dropdown {
            match key {
                Key::Up | Key::Down => menu.step(key == Key::Down),
                Key::Enter | Key::Space => {
                    let row = menu.focus;
                    self.choose_dropdown_row(row);
                }
                Key::Escape | Key::Tab => self.dropdown = None,
                _ => {}
            }
            return true;
        }
        if matches!(key, Key::Escape) && self.card_drag.is_some() {
            self.finish_card_drag(false);
            return true;
        }
        use crate::text_edit::Edit;
        let edit = match key {
            Key::Left => Some(Edit::Left),
            Key::Right => Some(Edit::Right),
            Key::Backspace => Some(Edit::Backspace),
            _ => None,
        };
        if edit.is_some_and(|edit| self.edit_text(edit)) { return true; }
        if self.picker.is_some() && matches!(key, Key::Escape | Key::Enter) && self.preset_name.is_none() {
            return self.picker_key(key);
        }
        if self.open && self.preset_name.is_some() {
            match key {
                Key::Escape=>self.preset_name=None,
                Key::Enter=>self.save_preset(),
                Key::Char(c)=>{self.text_input(&c.to_string());},
                Key::Space=>{self.text_input(" ");},
                _=>{}
            }
            return true;
        }
        if self.open && self.editing.is_some() {
            match key {
                Key::Escape => self.editing = None,
                Key::Enter => {
                    let (i, text) = self.editing.clone().unwrap();
                    match text_value(
                        &self.fields[i],
                        &self.descriptors[self.selected].settings_schema,
                        &text,
                    ) {
                        Ok(v) => {
                            let key = &self.fields[i].key;
                            match v {
                                Some(v) => {
                                    self.settings[key] = v;
                                }
                                None => {
                                    self.settings.as_object_mut().unwrap().remove(key);
                                }
                            }
                            self.editing = None;
                            self.changed();
                        }
                        Err(e) => self.status = e,
                    }
                }
                Key::Char(c) => {
                    self.text_input(&c.to_string());
                }
                Key::Space => {
                    self.text_input(" ");
                }
                _ => {}
            }
            return true;
        }
        if !self.open {
            return false;
        }
        if self.picker.is_some() { return self.picker_key(key); }
        match key {
            Key::Char('a' | 'A') => { self.open_picker(); true }
            Key::Backspace => { self.remove_selected(); true }
            Key::Tab => {
                if self.shown().is_some() {
                    self.show_rendered = !self.show_rendered;
                } else {
                    self.status = "No rendered frame at this position · press P to preview".into();
                }
                true
            }
            // Space plays and pauses here as on every page; B bypasses the
            // focused stage (its switch).
            Key::Space | Key::Char(' ') => { self.toggle_play = true; true }
            Key::Char('b' | 'B') => { self.bypass_focused(); true }
            Key::PreviousKeyframe => {
                self.jump(false);
                true
            }
            Key::NextKeyframe => {
                self.jump(true);
                true
            }
            // ⇧P previews the segment. ⌘R writes a file on the other pages,
            // so it means nothing here.
            Key::Render => true,
            Key::Char('P') => {
                if self.modifies_video() { self.request_segment(); }
                true
            }
            Key::Char('p') => {
                self.activate_preview();
                true
            }
            Key::Char('`') => {
                self.cycle_render(1);
                true
            }
            Key::Char('~') => {
                self.cycle_render(-1);
                true
            }
            Key::Left => {
                self.step(-1);
                true
            }
            Key::Right => {
                self.step(1);
                true
            }
            Key::Char('m' | 'M' | 'c' | 'C' | 't' | 'T') => true,
            Key::SaveProject => {
                self.status =
                    "Process previews do not write media. Use Timeline for editing exports.".into();
                true
            }
            _ => false,
        }
    }
    fn bounds(vp: (f32, f32)) -> RectPx {
        RectPx {
            x: 0.0,
            y: 44.0,
            w: vp.0,
            h: (vp.1 - 44.0).max(1.0),
        }
    }
    /// Where the columns end: the footer bar's top.
    fn bottom(vp: (f32, f32)) -> f32 {
        vp.1 - FOOTER_H
    }
    fn footer(vp: (f32, f32)) -> RectPx {
        RectPx { x: 0.0, y: Self::bottom(vp), w: vp.0, h: FOOTER_H }
    }
    /// Top of the processor list below the source summary and chain heading.
    fn group_top(&self, vp: (f32, f32)) -> f32 {
        let _ = vp;
        HEADER_H + SOURCE_SUMMARY_H + 44.0
    }
    fn list_top(&self, vp: (f32, f32)) -> f32 {
        self.group_top(vp) + GROUP_PAD
    }
    /// The grip strip and the visible part of the focused inspector, as
    /// the Sources rail lays them out, and only when the list keeps room
    /// for one card and its footer line.
    /// Where the rail's panes end, above its bottom padding. Processors are
    /// reordered by dragging their cards; there is no button strip here.
    fn actions_top(vp: (f32, f32)) -> f32 {
        Self::bottom(vp) - RAIL_PAD_Y
    }
    fn detail(&self, vp: (f32, f32)) -> (RectPx, RectPx) {
        let side = self.side_rect(vp);
        let bottom = Self::actions_top(vp);
        let top = if self.added.iter().any(|v| *v) {
            let preset = self.preset_panel(vp);
            preset.y + preset.h + 100.
        } else { HEADER_H };
        let preferred = if self.added.iter().any(|v| *v) && self.visible_renders().next().is_none() {
            SECTION_HEAD_H
        } else {
            (vp.1 * 0.25).max(110.)
        };
        let height = ((bottom - top - RAIL_GRIP_H).max(0.) * self.detail_fold.fraction()).min(
            preferred * self.detail_fold.fraction());
        let pane = RectPx { x: side.x + RAIL_PAD_X, y: bottom - height,
            w: (side.w - 2. * RAIL_PAD_X).max(0.), h: height };
        let grip = RectPx { x: side.x, w: side.w, y: pane.y - RAIL_GRIP_H, h: RAIL_GRIP_H };
        (grip, pane)
    }
    fn list(&self, viewport: PageViewport) -> RectPx {
        let y = self.list_top(viewport.size);
        RectPx { x: viewport.panel_x, y, w: viewport.panel_width,
            h: (Self::actions_top(viewport.size) - GROUP_PAD - PIPELINE_FOOTER_H - y).max(CARD_PITCH) }
    }
    /// Processor `i`'s row; a row the filter hides has no area.
    fn card(&self, i: usize, viewport: PageViewport) -> RectPx {
        let vp = viewport.size;
        let Some(at) = self.visible().iter().position(|v| *v == i) else {
            return RectPx { x: 0.0, y: -1e4, w: 0.0, h: 0.0 };
        };
        RectPx {
            x: viewport.panel_x + RAIL_PAD_X + 1.0 + GROUP_PAD,
            y: self.list_top(vp) + at as f32 * CARD_PITCH - self.list_scroll,
            w: viewport.panel_width - 2.0 * (RAIL_PAD_X + 1.0 + GROUP_PAD),
            h: ROW_H,
        }
    }
    fn card_offset(&self, i: usize, now: Instant) -> (f32, f32) {
        self.card_slides.get(&self.descriptors[i].id).map_or((0.0, 0.0), |s| s.offset(now))
    }
    fn animated_card(&self, i: usize, viewport: PageViewport, now: Instant) -> RectPx {
        if let Some(drag) = self.card_drag && drag.active && i == self.selected {
            return RectPx { x: drag.rect.x + self.cursor.0 - drag.origin.0,
                y: drag.rect.y + self.cursor.1 - drag.origin.1, ..drag.rect };
        }
        let r = self.card(i, viewport);
        let offset = self.card_offset(i, now);
        RectPx { x: r.x + offset.0, y: r.y + offset.1, ..r }
    }
    fn animate_card_gap(&mut self, now: Instant) {
        let visible = self.visible();
        let mut order = visible.clone();
        if let Some(to) = self.card_drag.and_then(|d| d.target) {
            order.retain(|&i| i != self.selected);
            let slot = order.iter().filter(|&&i| i - usize::from(i > self.selected) < to).count();
            order.insert(slot, self.selected);
        }
        for (old, &i) in visible.iter().enumerate() {
            let new = order.iter().position(|&j| j == i).unwrap();
            let to = (0.0, (new as f32 - old as f32) * CARD_PITCH);
            let from = self.card_offset(i, now);
            self.card_slides.insert(self.descriptors[i].id.clone(), CardSlide { from, to, at: now });
        }
    }
    fn finish_card_drag(&mut self, commit: bool) {
        let Some(drag) = self.card_drag else { return };
        let now = Instant::now();
        // Capture screen positions before changing the model, including the
        // floating row, so dropping or cancelling never snaps a row sideways.
        let positions: Vec<_> = self.visible().into_iter().map(|i|
            (self.descriptors[i].id.clone(), self.animated_card(i, drag.viewport, now))).collect();
        self.card_drag = None;
        if commit && let Some(to) = drag.target { self.move_selected_to(to); }
        self.card_slides.clear();
        if !drag.active { return; }
        for (id, old) in positions {
            let i = self.descriptors.iter().position(|d| d.id == id).unwrap();
            let new = self.card(i, drag.viewport);
            self.card_slides.insert(id, CardSlide {
                from: (old.x - new.x, old.y - new.y), to: (0.0, 0.0), at: now,
            });
        }
    }
    fn floating_card(&self) -> bool {
        self.card_drag.is_some_and(|d| d.active)
            || (self.card_drag.is_none() && self.descriptors.get(self.selected)
                .and_then(|d| self.card_slides.get(&d.id))
                .is_some_and(|s| s.from != (0.0, 0.0) && s.at.elapsed().as_secs_f32() < CARD_SLIDE_S))
    }
    /// A binding's mask counts only if something is painted: an empty one
    /// leaves the input unset (no tick, the warning stays).
    fn missing_mask(&self, i: usize) -> Option<&str> {
        use abner_processor_api::SpatialInputKind as K;
        let id = &self.descriptors[i].id;
        self.declarations.get(id)?.iter().find(|d| d.required
            && matches!(d.kind, K::Mask | K::MaskedImage)
            && !self.binding(id, &d.key).is_some_and(|b| has_mask(&b)))
            .map(|d| d.key.as_str())
    }
    /// Whether the stage declares a required mask at all; with `missing_mask`
    /// this picks the row's alert triangle (unset) or tick (applied).
    fn requires_mask(&self, i: usize) -> bool {
        use abner_processor_api::SpatialInputKind as K;
        self.declarations.get(&self.descriptors[i].id)
            .is_some_and(|ds| ds.iter().any(|d| d.required && matches!(d.kind, K::Mask | K::MaskedImage)))
    }
    fn mask_warning(c: RectPx) -> RectPx {
        RectPx { x: c.x + c.w - 70., y: c.y + (c.h - 16.) / 2., w: 16., h: 16. }
    }
    fn draw_processor_card(&self, items: &mut Vec<Item>, i: usize, c: RectPx, floating: bool) {
        let active = i == self.selected;
        let hover = self.card_drag.is_none() && self.hovered(c);
        if floating {
            items.push(Item::Rect(RectItem { radius: 10.0,
                ..RectItem::new(RectPx { x: c.x - 3.0, y: c.y + 4.0, w: c.w + 6.0, h: c.h + 4.0 },
                    [0.0, 0.0, 0.0, 0.45]) }));
        }
        items.push(Item::Rect(RectItem { radius: 8.0, border_w: if active { 1.0 } else { 0.0 },
            border_color: hex_color(SOURCE_RING),
            ..RectItem::new(c, hex_color(if floating { 0x232323 } else if hover && !active { 0x0c0c0c } else { 0x121212 })) }));
        let switch = Self::card_switch(c);
        let icon_x = c.x + 7.;
        items.push(Item::FrameIcon { x: icon_x, y: c.y + (c.h - 17.) / 2., index: 17 });
        let tx = icon_x + 24.;
        let badge = self.requires_mask(i);
        if badge {
            let warning = Self::mask_warning(c);
            items.push(Item::FrameIcon { x: warning.x, y: warning.y,
                index: if self.missing_mask(i).is_some() { 14 } else { 15 } });
        }
        items.push(Item::Text(TextItem { regular: true, valign: VAlign::Middle, max_width: Some((switch.x - tx - if badge { 32.0 } else { 6.0 }).max(1.)),
            ..TextItem::new(tx, c.y + c.h / 2.0, 11.0,
                hex_color(if self.enabled[i] || active { 0xe6e6e6 } else { 0x8c8c8c }), self.descriptors[i].name.as_str()) }));
        draw_rail_switch(items, switch, self.switch_position(i, Instant::now()));
    }
    /// The row's pill switch: shared by painting and hit testing.
    fn card_switch(r: RectPx) -> RectPx {
        RectPx { x: r.x + r.w - 46.0, y: r.y + (r.h - 18.0) / 2.0, w: 34.0, h: 18.0 }
    }
    fn right(&self, vp: (f32, f32)) -> f32 {
        if self.settings_hidden && self.fullscreen_inspector.is_none() { return 0.0; }
        (vp.0 * 0.23).clamp(200.0, 290.0)
    }
    fn canvas_layout(&self, viewport: PageViewport) -> Canvas {
        let vp = viewport.size;
        let x=viewport.sidebar_width;
        let width = Canvas::column_width(vp.0, x, self.right(vp));
        let mut layout = Canvas::layout(RectPx{x,y:HEADER_H,w:width,h:(Self::bottom(vp)-HEADER_H).max(0.)}, Some(BarPosition::Below),
            Some(TimelineAttachment{x,width,lanes_height:0.,
                transport_height:75.+if self.log.shown {PROGRESS_H+12.} else {0.}}));
        if width < TWO_ROW_BAR_W && !self.editor_bar && self.active_editor.is_none() {
            let extra = 30_f32.min(layout.r.h);
            layout.r.h -= extra;
            let bar = layout.button_bar.as_mut().unwrap();
            bar.r.y -= extra;
            bar.r.h += extra;
        }
        layout
    }
    pub(crate) fn viewer(&self, viewport: PageViewport) -> RectPx { self.canvas_layout(viewport).r }
    /// The part of the viewer the picture fits into: all of it, or below the
    /// embedded editor's bar while one is up, so a tall picture's top crop
    /// handles never sit under Save / Apply.
    pub(crate) fn picture_area(&self, viewport: PageViewport) -> RectPx {
        let v = self.viewer(viewport);
        if !self.editor_bar { return v; }
        let top = (HEADER_H + ButtonBar::HEIGHT).min(v.y + v.h);
        if top <= v.y { return v; }
        RectPx { y: top, h: v.h - (top - v.y), ..v }
    }
    fn comparing(&self) -> bool {
        !self.editor_bar && self.active_editor.is_none() && self.shown().is_some()
    }

    fn progress_panel(&self, viewport: PageViewport) -> RectPx {
        let canvas = self.viewer(viewport);
        let bottom = Self::bottom(viewport.size);
        if !self.log.shown {
            return RectPx { x: canvas.x, y: bottom, w: 0.0, h: 0.0 };
        }
        RectPx { x: canvas.x, y: bottom - 12.0 - PROGRESS_H, w: canvas.w, h: PROGRESS_H }
    }
    /// The log's rows inside the panel, the same rect drawn and scrolled.
    fn log_area(&self, viewport: PageViewport) -> RectPx {
        RenderLog::body(self.progress_panel(viewport))
    }
    /// Closes the pane. The log is kept; the next render brings both back.
    fn log_close(&self, viewport: PageViewport) -> RectPx {
        RenderLog::close_rect(self.progress_panel(viewport))
    }
    #[cfg(test)]
    fn log_overflow(&self, viewport: PageViewport) -> f32 {
        self.log.overflow(self.progress_panel(viewport), self.busy)
    }
    fn log_push(&mut self, kind: LogKind, text: impl AsRef<str>) {
        let at = if kind == LogKind::Start { 0.0 }
            else if self.busy { self.busy_since.elapsed().as_secs_f64() }
            else { self.render_elapsed.as_secs_f64() };
        self.log.push(kind, at, text.as_ref());
        if kind == LogKind::Error { self.log_held = true; }
    }
    /// Fullscreen while a render runs: the picture's area and the log's.
    pub(crate) fn fullscreen_split(&self, vp: (f32, f32)) -> Option<(RectPx, RectPx)> {
        let dims = self.shown().filter(|_| self.show_rendered).map_or(self.source_dims, |f| f.output);
        (self.open && (self.busy || self.log_held)).then(|| crate::render_log::fullscreen_split(vp, (dims[0], dims[1])))
    }
    /// A press on the fullscreen log's close button: once the render is
    /// over, the held log goes away.
    pub(crate) fn fullscreen_log_click(&mut self, x: f32, y: f32, vp: (f32, f32)) -> bool {
        let Some((_, panel)) = self.fullscreen_split(vp) else { return false };
        if !self.log.lines.is_empty() && hit(RenderLog::copy_rect(panel, !self.busy), x, y) {
            self.log.copy();
            return true;
        }
        if !self.busy && hit(RenderLog::close_rect(panel), x, y) {
            self.log_held = false;
            return true;
        }
        hit(panel, x, y)
    }
    /// The wheel over the fullscreen log.
    pub(crate) fn scroll_fullscreen(&mut self, dy: f32, cursor: (f32, f32), vp: (f32, f32)) -> bool {
        let Some((_, panel)) = self.fullscreen_split(vp) else { return false };
        if !hit(RenderLog::body(panel), cursor.0, cursor.1) { return false; }
        self.log.wheel(dy, panel, self.busy);
        true
    }
    /// The page's call to action ends the bar: Preview (P), which becomes
    /// Cancel while a render runs and Redo after one failed.
    fn preview_button(&self, viewport: PageViewport) -> RectPx {
        let bar = self.tool_bar(viewport);
        let c = bar.content();
        let width = c.w.min(96.);
        RectPx { x: c.x + c.w - width, y: bar.r.y + bar.r.h - 35., w: width, h: 30. }
    }
    /// The loop switch and its label, on the bar's left after the lengths
    /// (Rob, 2026-12-19): switch first, the label right beside it.
    fn loop_button(&self, viewport: PageViewport) -> RectPx {
        let last = self.length_button(viewport, LENGTHS.len() - 1);
        let end = self.preview_button(viewport).x - ButtonBar::GROUP_GAP;
        // No room on a narrow bar: an empty rect, neither drawn nor hit.
        let x = (last.x + last.w + ButtonBar::GROUP_GAP + 4.).min(end);
        RectPx { x, y: last.y + last.h / 2. - 12., w: (end - x).clamp(0., 150.), h: 24. }
    }
    fn length_button(&self, viewport: PageViewport, i: usize) -> RectPx {
        let bar = self.tool_bar(viewport);
        let c = bar.content();
        let w = ((c.w + 3.) / LENGTHS.len() as f32).min(33.75);
        RectPx { x: c.x + i as f32 * (w - 1.), y: bar.r.y + 8., w, h: 18. }
    }
    /// The bar's button: the length is the segmented control beside it.
    fn bar_preview_label(&self) -> &'static str {
        if self.busy { "Cancel" } else if self.render_error.is_some() { "Redo" } else { "Preview" }
    }
    fn info_description(&self) -> Option<&str> {
        let descriptor = self.descriptors.get(self.selected)?;
        self.descriptions.get(&descriptor.id).map(String::as_str)
    }

    fn info(&self, vp: (f32, f32)) -> RectPx {
        let pane = self.side_rect(vp);
        let description = vp.1 >= 600.;
        let h = INFO_H + if description { INFO_DESCRIPTION_H } else { 0. };
        RectPx { h, ..pane }
    }

    fn preset_panel(&self, vp: (f32, f32)) -> RectPx {
        let info = self.info(vp);
        RectPx { x: info.x + 20., y: info.y + info.h + 20., w: info.w - 40., h: 37. }
    }
    /// The renders pane's rows, under its heading strip.
    fn renders_list(&self, viewport: PageViewport) -> RectPx {
        let (_, pane) = self.detail(viewport.size);
        crate::app::sidebar_section_body(pane)
    }
    fn render_rows_area(&self, viewport: PageViewport) -> RectPx {
        let list = self.renders_list(viewport);
        RectPx { x: list.x + RENDER_PAD, y: list.y + RENDER_PAD,
            w: (list.w - 2. * RENDER_PAD).max(0.), h: (list.h - 2. * RENDER_PAD).max(0.) }
    }
    /// Row `n` of the pane, newest render first.
    fn render_row(&self, n: usize, viewport: PageViewport) -> RectPx {
        let area = self.render_rows_area(viewport);
        RectPx { y: area.y + n as f32 * RENDER_PITCH - self.renders_scroll, h: RENDER_ROW, ..area }
    }
    fn render_delete(row: RectPx) -> RectPx {
        RectPx { x: row.x + row.w - 28.0, y: row.y + (row.h - 22.0) / 2.0, w: 22.0, h: 22.0 }
    }
    pub(crate) fn timeline(&self, viewport: PageViewport) -> RectPx {
        let controls = self.transport(viewport);
        let canvas = self.viewer(viewport);
        let padding = controls.x - canvas.x;
        let x = controls.x + controls.width + padding;
        RectPx { x, y: controls.y, w: (canvas.x + canvas.w - padding - x).max(1.), h: 32. }
    }
    fn transport(&self, viewport: PageViewport) -> PreviewTransport {
        let r = self.canvas_layout(viewport).timeline.unwrap().transport;
        let padding = if r.w < 350. { 4. } else { 20. };
        let width = (r.w - 3. * padding - 40.).clamp(1., PreviewTransport::WIDTH);
        PreviewTransport { x: r.x + padding, y: r.y + 20., width }
    }
    /// Preset controls use the same bounds for drawing and pointer input.
    fn preset_buttons(&self, vp: (f32, f32)) -> [RectPx; 5] {
        if self.picker.is_some() {
            let settings = self.picker_layout(vp).settings;
            return picker::preset_rects(settings.x, settings.y + 23.0, settings.w);
        }
        let panel = self.preset_panel(vp);
        let field = RectPx { x: panel.x, y: panel.y + 14., w: panel.w - 52., h: 23. };
        let save = RectPx { x: field.x + field.w + 1., w: 25., ..field };
        let delete = RectPx { x: save.x + 26., ..save };
        let absent = RectPx { w: 0., ..field };
        [field, absent, absent, save, delete]
    }
    fn begin_save_preset(&mut self) {
        if let Some((i, value)) = &self.editing {
            match text_value(
                &self.fields[*i],
                &self.descriptors[self.selected].settings_schema,
                value,
            ) {
                Ok(Some(value)) => self.settings[&self.fields[*i].key] = value,
                Ok(None) => {
                    self.settings
                        .as_object_mut()
                        .unwrap()
                        .remove(&self.fields[*i].key);
                }
                Err(e) => {
                    self.status = e;
                    return;
                }
            }
            self.changed();
        }
        let d = &self.descriptors[self.selected];
        self.editing = None;
        self.preset_name = Some(
            d.presets
                .get(self.preset)
                .filter(|p| self.user_presets.contains_key(&p.id))
                .map(|p| p.name.clone())
                .unwrap_or_else(|| {
                    let mut n = 1;
                    loop {
                        let name = format!("Custom {n}");
                        if !d.presets.iter().any(|p| p.name == name) {
                            break name;
                        }
                        n += 1;
                    }
                }),
        );
        self.text_cursor = Default::default();
        self.status = "Name the preset, then press Enter or Save. Escape cancels.".into();
    }
    fn save_preset(&mut self) {
        let Some(name) = self.preset_name.clone() else {
            self.begin_save_preset();
            return;
        };
        let Some(root) = &self.preset_dir else {
            self.status = "Config directory unavailable; preset was not saved.".into();
            return;
        };
        let d = &mut self.descriptors[self.selected];
        // Saving over a custom preset keeps the description written in its file.
        let description = d
            .presets
            .iter()
            .find(|p| p.name == name.trim() && self.user_presets.contains_key(&p.id))
            .map(|p| p.description.clone())
            .unwrap_or_default();
        match crate::processor_presets::save(root, &d.id, &name, &description, &self.settings) {
            Ok(path) => {
                let id = format!("user:{}", path.display());
                let preset = abner_processor_api::Preset {
                    id: id.clone(),
                    name: name.trim().into(),
                    description,
                    settings: self.settings.clone(),
                };
                self.preset = if let Some(i) = d.presets.iter().position(|p| p.id == id) {
                    d.presets[i] = preset;
                    i
                } else {
                    d.presets.push(preset);
                    d.presets.len() - 1
                };
                self.user_presets.insert(id, path);
                self.preset_name = None;
                self.remember_preset();
                self.status = format!("Saved preset {}", name.trim());
            }
            Err(e) => self.status = format!("Could not save preset: {e}"),
        }
    }
    fn delete_preset(&mut self) {
        let d = &mut self.descriptors[self.selected];
        let Some(p) = d.presets.get(self.preset) else {
            return;
        };
        let Some(path) = self.user_presets.get(&p.id) else {
            self.status = "Built-in presets cannot be deleted.".into();
            return;
        };
        let Some(root) = &self.preset_dir else {
            return;
        };
        match crate::processor_presets::delete(root, &d.id, path) {
            Ok(()) => {
                let p = d.presets.remove(self.preset);
                self.user_presets.remove(&p.id);
                self.preset = if d.presets.is_empty() {
                    usize::MAX
                } else {
                    self.preset.min(d.presets.len() - 1)
                };
                self.preset_name = None;
                self.apply_preset();
                self.status = format!("Deleted preset {}", p.name);
            }
            Err(e) => self.status = format!("Could not delete preset: {e}"),
        }
    }
    fn remember_preset(&mut self) {
        let descriptor = &self.descriptors[self.selected];
        let presets = self.picker.as_mut().map_or(&mut self.selected_presets, |p| &mut p.presets);
        if let Some(p) = descriptor.presets.get(self.preset) {
            presets.insert(descriptor.id.clone(), p.id.clone());
        } else {
            presets.remove(&descriptor.id);
        }
    }
    pub(crate) fn segment_pipeline(&self, start: f64, end: f64) -> crate::spatial::ClipPipeline {
        let stages = self.export_setup().1;
        let presets = stages.iter().filter_map(|(id, _)| {
            Some((id.clone(), self.selected_presets.get(id)?.clone()))
        }).collect();
        crate::spatial::ClipPipeline { start, end, stages, presets }
    }
    fn apply_preset(&mut self) {
        self.remember_preset();
        self.settings = defaults(&self.fields);
        if let Some(p) = self.descriptors[self.selected].presets.get(self.preset)
            && let Some(map) = p.settings.as_object()
        {
            for (k, v) in map {
                self.settings[k] = v.clone();
            }
        }
        self.preset_name = None;
        self.changed();
    }
    pub(crate) fn inspector_interacting(&self) -> bool {
        self.dragging.is_some() || self.editing_text() || self.dropdown_open()
    }

    pub(crate) fn draw_settings(&self, items: &mut Vec<Item>, viewport: PageViewport) {
        let vp = viewport.size;
        self.draw_renders(items, viewport);
        if !self.added.iter().any(|v| *v) { return; }
        self.draw_info(items, vp);
        let preset = self.preset_panel(vp);
        for (name, y, width) in [("PRESETS", preset.y, 44.), ("SETTINGS", preset.y + preset.h + 25., 50.)] {
            items.push(Item::Rect(RectItem { radius: 2., ..RectItem::new(
                RectPx { x: preset.x, y, w: width, h: 11. }, hex_color(0xffd400)) }));
            items.push(Item::Text(TextItem { regular: true, tracking: 0.6,
                ..TextItem::new(preset.x + 3., y, 8., hex_color(0), name) }));
        }
        self.draw_preset_controls(items, self.preset_buttons(vp));
        let clip = self.fields_clip(vp);
        self.draw_fields(items, viewport, clip);
    }
    fn slider_fraction(&self, row: RectPx, x: f32) -> f64 {
        let (start, width) = slider_span(row);
        ((x - start) / width) as f64
    }

    fn draw_fields(&self, items: &mut Vec<Item>, viewport: PageViewport, clip: RectPx) {
        let vp = viewport.size;
        use figleaf::StrokeAlign;
        use picker::{field_title, picker_text, ui_shape};

        let Some(d) = self.descriptors.get(self.selected) else {
            return;
        };
        let in_picker = self.picker.is_some();
        let ink = hex_color(0xd1d1d1);
        let blue = hex_color(0x0059ff);
        items.push(Item::Clip(Some(clip)));
        for (i, f) in self.fields.iter().enumerate() {
            let row = if self.picker.is_some() {
                self.picker_row_in(i, clip)
            } else {
                self.row(i, vp)
            };
            if row.y + row.h < clip.y || row.y > clip.y + clip.h {
                continue;
            }
            if matches!(f.kind, Kind::Spatial { .. }) && row.w < 122. {
                let (label, kind) = f.title.rsplit_once(" (").unwrap_or((&f.title, ""));
                picker_text(items, row.x, row.y, 11., label, ink, row.w);
                picker_text(
                    items,
                    row.x,
                    row.y + 12.,
                    11.,
                    &format!("({kind}"),
                    ink,
                    row.w,
                );
            } else if !matches!(f.kind, Kind::Number { .. } | Kind::Bool) {
                picker_text(
                    items,
                    row.x,
                    row.y + if in_picker { 3.0 } else { 0.0 },
                    10.0,
                    &f.title,
                    ink,
                    if in_picker && matches!(f.kind, Kind::Enum(_)) {
                        self.choice_box(row).x - row.x - 6.0
                    } else if in_picker {
                        row.w - 52.0
                    } else {
                        row.w
                    },
                );
            }
            let value = &self.settings[&f.key];
            let editing = self.editing.as_ref().filter(|(n, _)| *n == i);
            let shown = if let Kind::Spatial { key, crop } = &f.kind {
                let configured = self
                    .binding(&self.descriptors[self.selected].id, key)
                    .is_some_and(|b| {
                        if *crop {
                            b.crop.is_some()
                        } else {
                            has_mask(&b)
                        }
                    });
                if configured {
                    "Edit…".into()
                } else {
                    "Choose…".into()
                }
            } else {
                editing.map_or_else(
                    || {
                        if value.is_null() {
                            "Automatic".into()
                        } else {
                            f.shown(value)
                        }
                    },
                    |(_, s)| s.clone(),
                )
            };
            if let Kind::Number { min, max, .. } = f.kind {
                let value_rect = slider_value(row);
                let hovered = self.hovered(row);
                let focused = editing.is_some();
                field_title(items, row, &f.title, ink);
                let mut value_box = ui_shape(
                    value_rect,
                    hex_color(if focused || hovered {
                        0x1a1a1a
                    } else {
                        0x0a0a0a
                    }),
                )
                .radius(4.0);
                if !in_picker || focused || !hovered {
                    value_box = value_box.stroke(
                        1.0,
                        if focused {
                            blue
                        } else {
                            hex_color(if in_picker { 0x303234 } else { 0xffffff })
                        },
                        StrokeAlign::Inside,
                    );
                }
                items.push(Item::Shape(value_box));
                self.draw_field_value(items, value_rect, &shown, ink, 2.0, focused, true);
                let amount =
                    ((value.as_f64().unwrap_or(min) - min) / (max - min)).clamp(0., 1.) as f32;
                let track = RectPx { x: row.x, y: row.y + 24., w: row.w, h: 8. };
                items.push(Item::Shape(ui_shape(track, hex_color(0x303132)).radius(2.)));
                let (start, width) = slider_span(row);
                let thumb = RectPx { x: start + width * amount - 7., w: 14., ..track };
                items.push(Item::Shape(ui_shape(thumb, blue).radius(2.)));
            } else if let Kind::Spatial { key, crop } = &f.kind {
                let wide = !*crop;
                let r = if wide { mask_tile(row) } else { spatial_button(row) };
                let hovered = self.hovered(r);
                let active = self
                    .active_editor
                    .as_ref()
                    .is_some_and(|(id, input, is_crop)| {
                        id == &d.id && input == key && is_crop == crop
                    });
                let binding = self.binding(&d.id, key);
                let configured = binding.as_ref().is_some_and(|b| {
                    if *crop {
                        b.crop.is_some()
                    } else {
                        has_mask(b)
                    }
                });
                items.push(Item::Shape(
                    ui_shape(r, hex_color(if hovered { 0x1a1a1a } else { 0x0a0a0a }))
                        .radius(6.0)
                        .stroke(
                            1.0,
                            hex_color(if active { 0xff8800 } else { 0x303234 }),
                            StrokeAlign::Inside,
                        ),
                ));
                let thumb = RectPx {
                    x: r.x + 4.,
                    y: r.y + 4.,
                    w: r.w - 8.,
                    h: r.h - 8.,
                };
                if configured {
                    let uv = if *crop {
                        let b = binding.as_ref().unwrap();
                        let [x, y, w, h] = b.crop.unwrap();
                        [
                            x as f32 / b.dimensions[0].max(1) as f32,
                            y as f32 / b.dimensions[1].max(1) as f32,
                            (x + w) as f32 / b.dimensions[0].max(1) as f32,
                            (y + h) as f32 / b.dimensions[1].max(1) as f32,
                        ]
                    } else {
                        [0., 0., 1., 1.]
                    };
                    items.push(Item::Video {
                        a: self.source,
                        b: self.source,
                        r: thumb,
                        uv,
                        mode: VideoMode::Tex,
                        p0: 0.,
                        p1: 0.,
                    });
                    if !crop {
                        let b = binding.as_ref().unwrap();
                        if let Some(mask) = &b.mask {
                            draw_mask_preview(items, thumb, b.dimensions, mask);
                        }
                    }
                    if hovered {
                        items.push(Item::Shape(ui_shape(thumb, [1., 1., 1., 0.025])));
                    }
                } else {
                    items.push(Item::Shape(ui_shape(
                        thumb,
                        hex_color(if hovered { 0x353535 } else { 0x232323 }),
                    )));
                }
                // An applied mask shows as its coverage; the plate would hide it.
                if !(wide && configured) {
                    let plate = if wide { 56.0 } else { 40.0 };
                    let icon_plate = RectPx {
                        x: thumb.x + (thumb.w - plate) / 2.0,
                        y: thumb.y + (thumb.h - plate) / 2.0,
                        w: plate,
                        h: plate,
                    };
                    items.push(Item::Shape(
                        ui_shape(icon_plate, [0.0, 0.0, 0.0, if wide { 1.0 } else { 0.7 }]).radius(if wide { 10.0 } else { 6.0 }),
                    ));
                    items.push(Item::FrameIcon {
                        x: thumb.x + (thumb.w - 20.) / 2.,
                        y: thumb.y + (thumb.h - 20.) / 2.,
                        index: if *crop { 5 } else { 4 },
                    });
                }
                if !crop && f.required {
                    let inset = if wide { 6.0 } else { 0.0 };
                    items.push(Item::FrameIcon {
                        x: thumb.x + thumb.w - 18. - inset,
                        y: thumb.y + 2. + inset,
                        index: if configured { 15 } else { 14 },
                    });
                }
                if wide {
                    let [paint, detect] = mask_buttons(row);
                    // Below a keycap's worth of room the label keeps the button.
                    let keys = paint.w >= 104.0;
                    for (b, label, k) in [(paint, if configured { "Edit mask" } else { "Paint mask" }, "M"), (detect, "Autodetect", "D")] {
                        draw_panel_button(items, b, label, if keys { k } else { "" }, false,
                            self.hovered(b), false);
                    }
                }
            } else if matches!(f.kind, Kind::Bool) {
                field_title(items, row, &f.title, ink);
                let on = value.as_bool().unwrap_or(false);
                draw_rail_switch(
                    items,
                    RectPx {
                        x: row.x + row.w - 32.,
                        y: row.y + 2.,
                        w: 32.,
                        h: 16.,
                    },
                    if on { 1. } else { 0. },
                );
            } else {
                let is_choice = matches!(f.kind, Kind::Enum(_));
                let r = if is_choice { self.choice_box(row) } else { self.value_box(row) };
                let hovered = self.hovered(r);
                let focused = editing.is_some();
                items.push(Item::Shape(
                    ui_shape(
                        r,
                        hex_color(if hovered || focused {
                            0x1a1a1a
                        } else {
                            0x0a0a0a
                        }),
                    )
                    .radius(4.0)
                    .stroke(
                        1.0,
                        if focused { blue } else { hex_color(if in_picker { 0x303234 } else { 0xffffff }) },
                        StrokeAlign::Inside,
                    ),
                ));
                let label = if is_choice { self.dropdown_trigger(items, r, DropdownTarget::Setting(i)) } else { r };
                self.draw_field_value(items, label, &shown, ink, 6.0, focused, !is_choice);
            }
        }
        items.push(Item::Clip(None));

        self.draw_tooltip(items, viewport, clip);
    }
    fn choice_box(&self, row: RectPx) -> RectPx {
        if self.picker.is_some() {
            let w = (row.w * 0.55).min(180.0);
            RectPx { x: row.x + row.w - w, y: row.y, w, h: 20.0 }
        } else {
            self.value_box(row)
        }
    }

    fn value_box(&self, row: RectPx) -> RectPx {
        if self.picker.is_some() {
            slider_value(row)
        } else {
            RectPx { y: row.y + 16., h: 20., ..row }
        }
    }

    pub(crate) fn text_field_at(&self, vp: (f32, f32), x: f32, y: f32) -> bool {
        if self.dropdown.is_some() { return false; }
        let clip = if self.modal_open() {
            let layout = self.picker_layout(vp);
            if hit(layout.search, x, y) { return true; }
            if !hit(layout.settings, x, y) && !hit(layout.fields, x, y) { return false; }
            if !self.catalog_visible().contains(&self.selected) { return false; }
            layout.fields
        } else {
            if self.right(vp) == 0. || x < self.side_rect(vp).x { return false; }
            self.fields_clip(vp)
        };
        if self.preset_name.is_some() && hit(self.preset_buttons(vp)[0], x, y) { return true; }
        hit(clip, x, y) && self.fields.iter().enumerate().any(|(i, field)| {
            if !matches!(field.kind, Kind::Text | Kind::Number { .. }) { return false; }
            let row = if self.modal_open() { self.picker_row_in(i, clip) } else { self.row(i, vp) };
            let value = if matches!(field.kind, Kind::Text) { self.value_box(row) } else { slider_value(row) };
            hit(value, x, y)
        })
    }

    fn draw_field_value(
        &self,
        items: &mut Vec<Item>,
        r: RectPx,
        value: &str,
        ink: [f32; 4],
        pad: f32,
        editing: bool,
        typed: bool,
    ) {
        // A typed value (text, number) is SF Compact Rounded whether or not
        // it is being edited, so focusing the field never changes its face.
        // A choice keeps the mono label.
        if editing || typed {
            ui_label(
                items,
                r.x + r.w / 2.0,
                r.y + r.h / 2.0,
                10.0,
                ink,
                value,
                Align::Center,
                r.w - 2.0 * pad,
            );
            if editing {
                set_caret(items, &self.text_cursor);
            }
        } else {
            picker::field_label(
                items,
                RectPx {
                    x: r.x + pad,
                    w: r.w - 2.0 * pad,
                    ..r
                },
                value,
                ink,
            );
        }
    }
    fn spatial_count(&self) -> usize {
        self.fields.iter().take_while(|f|matches!(f.kind,Kind::Spatial{..})).count()
    }
    /// Mask inputs lead the settings, one full-width control each.
    fn mask_count(&self) -> usize {
        self.fields.iter().take_while(|f|matches!(f.kind,Kind::Spatial{crop:false,..})).count()
    }
    /// The focused stage's first mask input, for the M / D keys: asks the
    /// app for its editor, with the Autodetect panel up when `autodetect`.
    pub fn request_mask(&mut self, autodetect: bool) -> bool {
        if !self.open || self.picker.is_some() || self.preset_name.is_some() || self.editing.is_some() { return false; }
        let Some(key)=self.fields.iter().find_map(|f| match &f.kind { Kind::Spatial{key,crop:false}=>Some(key.clone()), _=>None }) else { return false; };
        let Some(d)=self.descriptors.get(self.selected) else { return false; };
        self.editor_request=Some((d.id.clone(),key,false));self.editor_autodetect=autodetect;self.editor_paint=!autodetect;
        true
    }
    #[cfg(test)]
    fn settings_rows(&self) -> usize {
        let spatial=self.spatial_count();let masks=self.mask_count();
        masks+(spatial-masks).div_ceil(2)+self.fields.len()-spatial
    }
    /// The height the spatial controls take at settings width `w`.
    fn spatial_height(&self,w:f32)->f32 {
        let masks=self.mask_count();
        masks as f32*mask_pitch(w)+(self.spatial_count()-masks).div_ceil(2) as f32*104.
    }
    fn field_pitch(&self,i:usize)->f32 {
        match self.fields[i].kind {
            Kind::Spatial { .. } => 104.,
            Kind::Number { .. } => 45.,
            _ => 50.,
        }
    }
    fn settings_height(&self,vp:(f32,f32))->f32 {
        let spatial=self.spatial_count();
        self.spatial_height(self.right(vp)-40.)+(spatial..self.fields.len()).map(|i|self.field_pitch(i)).sum::<f32>()
    }
    fn row(&self, i: usize, vp: (f32, f32)) -> RectPx {
        if self.picker.is_some() { return self.picker_row(i, vp); }
        let spatial=self.spatial_count();let masks=self.mask_count();
        let width=self.right(vp)-40.;
        let paired=i>=masks&&i<spatial;
        let column=if paired {(i-masks)%2}else{0};
        let offset=if i<masks {i as f32*mask_pitch(width)}
            else if paired {masks as f32*mask_pitch(width)+((i-masks)/2) as f32*104.}
            else {self.spatial_height(width)+(spatial..i).map(|j|self.field_pitch(j)).sum::<f32>()};
        let w=if paired {(width-12.)/2.}else{width};
        RectPx {
            x: self.side_rect(vp).x + 20.0 + column as f32*(w+12.),
            y: self.fields_clip(vp).y + offset - self.scroll,
            w,
            h: if i<masks {mask_pitch(width)-8.} else if paired {96.} else {36.},
        }
    }
    pub fn scroll(&mut self, dy: f32, cursor: (f32, f32), viewport: PageViewport) -> bool {
        let vp = viewport.size;
        if let Some(bounds) = self.dropdown_bounds(vp) {
            self.dropdown.as_mut().unwrap().scroll(bounds, dy, cursor);
            return true;
        }
        if self.modal_open() { self.picker_scroll(dy, cursor, vp); return true; }
        let r = Self::bounds(vp);
        if self.open && hit(r, cursor.0, cursor.1) {
            if hit(self.renders_list(viewport), cursor.0, cursor.1) {
                let overflow = self.visible_renders().count() as f32 * RENDER_PITCH - 4. - self.render_rows_area(viewport).h;
                self.renders_scroll = (self.renders_scroll - dy).clamp(0., overflow.max(0.));
                return true;
            }
            if viewport.panel_visible() && cursor.0 < viewport.panel_x + viewport.panel_width {
                let list = self.list(viewport);
                self.list_scroll = (self.list_scroll - dy).clamp(
                    0.0,
                    (self.visible().len() as f32 * CARD_PITCH - 3.0 - list.h).max(0.0),
                );
                if self.card_drag.is_some() { self.pointer(cursor.0, cursor.1, viewport); }
                return true;
            }
            if hit(self.log_area(viewport), cursor.0, cursor.1) {
                // Scrolled from its newest line, to the pixel: wheel up reads back.
                let panel = self.progress_panel(viewport);
                self.log.wheel(dy, panel, self.busy);
                return true;
            }
            if cursor.0 < vp.0 - self.right(vp) {
                // Over the canvas the app pans a zoomed picture, as on the
                // timeline; the rest of the middle column swallows it.
                return !hit(self.viewer(viewport), cursor.0, cursor.1);
            }
            self.scroll = (self.scroll - dy).clamp(
                0.0,
                (self.settings_height(vp) + 20. - self.fields_clip(vp).h).max(0.0),
            );
            return true;
        }
        false
    }
    pub fn click(&mut self, x: f32, y: f32, viewport: PageViewport) -> bool {
        let vp = viewport.size;
        if !self.open {
            return false;
        }
        self.card_drag = None;
        if let Some(bounds) = self.dropdown_bounds(vp) {
            if let Some(row) = self.dropdown.as_ref().unwrap().row_at(bounds, x, y) {
                self.choose_dropdown_row(row);
            } else {
                self.dropdown = None;
            }
            return true;
        }
        if self.modal_open() { return self.picker_click(x, y, vp); }
        if viewport.panel_visible() && self.pipeline_heading(viewport).1.is_some_and(|r| hit(r, x, y)) {
            self.clear_pipeline();
            return true;
        }
        if viewport.panel_visible() && hit(self.pipeline_button(viewport), x, y) {
            self.open_picker();
            return true;
        }
        let r = Self::bounds(vp);
        if !hit(r, x, y) {
            return false;
        }
        if hit(Self::footer(vp), x, y) { return true; }
        if !self.editor_bar && self.active_editor.is_none() {
            if hit(self.preview_button(viewport), x, y) {
                self.activate_preview();
                return true;
            }
            if hit(self.loop_button(viewport), x, y) {
                self.loop_preview = !self.loop_preview;
                if !self.loop_preview { self.autoplay = None; }
                return true;
            }
            if let Some(i) = (0..LENGTHS.len()).find(|i| hit(self.length_button(viewport, *i), x, y)) {
                self.length = i;
                return true;
            }
        }
        if !self.log.lines.is_empty() && hit(RenderLog::copy_rect(self.progress_panel(viewport), true), x, y) {
            self.log.copy();
            return true;
        }
        if hit(self.log_close(viewport), x, y) {
            self.log.shown = false;
            self.log_held = false;
            return true;
        }
        if !self.editor_bar && self.active_editor.is_none()
            && let Some(button) = self.selector_board(viewport).view_buttons(self.comparison)
                .into_iter().find(|b| b.contains(x, y)) {
            if self.comparing() {
                if button.selected && button.action == Mode::Overlay { self.show_rendered = !self.show_rendered; }
                self.comparison = button.action;
            }
            return true;
        }
        if hit(self.side_rect(vp), x, y) {
            let (grip, _) = self.detail(viewport.size);
            let renders = self.render_rows_area(viewport);
            if grip.h > 0.0 && hit(grip, x, y) {
                self.detail_fold.toggle();
            } else if self.renders_clear(viewport).is_some_and(|r| hit(r, x, y)) {
                self.clear_renders();
            } else if hit(renders, x, y) {
                let n = ((y - renders.y + self.renders_scroll) / RENDER_PITCH) as usize;
                let row = self.render_row(n, viewport);
                let id = self.visible_renders().rev().nth(n).map(|r| r.id);
                if let Some(id) = id && hit(row, x, y) {
                    if hit(Self::render_delete(row), x, y) {
                        self.delete_render(id);
                    } else {
                        self.open_render(id);
                    }
                }
            } else { return self.added.iter().any(|v| *v) && self.settings_click(x, y, vp); }
            return true;
        }
        if viewport.panel_visible() && x < viewport.panel_x + viewport.panel_width {
            if hit(self.list(viewport), x, y) {
                let now = Instant::now();
                // Later cards paint on top while rows slide past each other.
                let picked = self.visible().into_iter().rev().find_map(|index| {
                    let card = self.animated_card(index, viewport, now);
                    hit(card, x, y).then_some((index, card))
                });
                if let Some((index, card)) = picked {
                    if hit(Self::mask_warning(card), x, y) && let Some(key) = self.missing_mask(index) {
                        let key = key.to_owned();
                        self.select(index);
                        self.editor_request = Some((self.descriptors[index].id.clone(), key, false));
                    } else if hit(Self::card_switch(card), x, y) {
                        self.toggle_enabled(index);
                    } else {
                        if index != self.selected { self.select(index); }
                        self.cursor = (x, y);
                        self.card_drag = Some(CardDrag {
                            origin: (x, y), rect: card,
                            viewport, active: false, target: None,
                        });
                    }
                }
            }
            return true;
        }
        for (button, rect) in self.transport(viewport).buttons() {
            if hit(rect, x, y) {
                match button {
                    PreviewButton::Previous => self.jump(false),
                    PreviewButton::StepBack => self.step(-1),
                    PreviewButton::PlayPause => self.toggle_play = true,
                    PreviewButton::StepForward => self.step(1),
                    PreviewButton::Next => self.jump(true),
                }
                return true;
            }
        }
        let timeline = self.timeline(viewport);
        if hit(timeline, x, y) {
            self.scrubbing = true;
            self.seek = Some(self.timeline_time(x, timeline));
            return true;
        }
        self.settings_click(x, y, vp)
    }
    fn settings_click(&mut self, x: f32, y: f32, vp: (f32, f32)) -> bool {
        if self.picker.is_none() && self.right(vp) == 0.0 { return false; }
        if let Some(button) = self.preset_buttons(vp).iter().position(|r| hit(*r, x, y))
            && !self.descriptors.is_empty()
        {
            match button {
                3=>self.save_preset(),
                4=>self.delete_preset(),
                0 if self.preset_name.is_some()=>self.text_cursor.press(x),
                0 => {
                    if self.finish_field_edit() {
                        let presets = &self.descriptors[self.selected].presets;
                        let labels = std::iter::once("Default".to_owned()).chain(presets.iter().map(|p| p.name.clone())).collect();
                        let selected = self.preset.checked_add(1).unwrap_or(0);
                        self.dropdown = Some(Dropdown::new(DropdownTarget::Preset, labels, Some(selected)));
                    }
                }
                1|2=>{let count=self.descriptors[self.selected].presets.len()+1;let at=if self.preset<count-1{self.preset+1}else{0};let next=if button==1{(at+count-1)%count}else{(at+1)%count};self.preset=if next==0{usize::MAX}else{next-1};self.apply_preset();},
                _=>{}
            }
            return true;
        }
        if hit(self.fields_clip(vp), x, y) {
            self.preset_name=None;
            for i in 0..self.fields.len() {
                let row = self.row(i, vp);
                if !hit(row, x, y) {
                    continue;
                }
                let f = &self.fields[i];
                // A press in the field being edited places the caret; it
                // must not restart the edit from the stored value.
                let focused = self.editing.as_ref().is_some_and(|(n, _)| *n == i);
                if matches!(f.kind, Kind::Number { .. }) && hit(slider_value(row),x,y) {
                    if !focused {
                        self.text_cursor = Default::default();
                        self.editing = Some((i, self.settings[&f.key].to_string()));
                    }
                    self.text_cursor.press(x);
                    return true;
                }
                match &f.kind {
                    Kind::Number { min, max, integer } => {
                        if y<row.y+20. {return true;}
                        self.dragging = Some(i);
                        self.settings[&f.key] =
                            numeric(*min, *max, *integer, self.slider_fraction(row, x))
                    }
                    Kind::Enum(choices) => {
                        let selected = choices.iter().position(|c| self.settings.get(&f.key) == Some(&c.value));
                        let labels = choices.iter().map(|c| c.title.clone().unwrap_or_else(|| display_value(&c.value))).collect();
                        if self.finish_field_edit() {
                            self.dropdown = Some(Dropdown::new(DropdownTarget::Setting(i), labels, selected));
                        }
                        return true;
                    }
                    Kind::Bool => {
                        self.settings[&f.key] =
                            json!(!self.settings[&f.key].as_bool().unwrap_or(false))
                    }
                    Kind::Text if focused => {
                        self.text_cursor.press(x);
                        return true;
                    }
                    Kind::Text => {
                        self.text_cursor = Default::default();
                        self.text_cursor.press(x);
                        self.editing = Some((
                            i,
                            self.settings[&f.key]
                                .as_str()
                                .map(str::to_owned)
                                .unwrap_or_else(|| {
                                    if self.settings.get(&f.key).is_some() {
                                        self.settings[&f.key].to_string()
                                    } else {
                                        String::new()
                                    }
                                }),
                        ));
                        return true;
                    }
                    Kind::Spatial{key,crop} => {
                        let autodetect = !*crop && hit(mask_buttons(row)[1],x,y);
                        let pressed = if *crop { hit(spatial_button(row),x,y) }
                            else { autodetect || hit(mask_tile(row),x,y) || hit(mask_buttons(row)[0],x,y) };
                        if !pressed {return true;}
                        if let Some(p) = self.picker.as_mut() { p.message="Add this processor, then choose its spatial inputs.".into(); return true; }
                        self.editor_autodetect=autodetect;
                        self.editor_paint = !*crop && hit(mask_buttons(row)[0],x,y);
                        self.editor_request=Some((self.descriptors[self.selected].id.clone(),key.clone(),*crop));return true;
                    }
                    Kind::Unsupported => {
                        self.status =
                            "This input type is not supported by the preview editor".into();
                        return true;
                    }
                }
                self.editing = None;
                self.changed();
                return true;
            }
        }
        true
    }
    /// Re-ask the chain's output rate when the source rate or the chain
    /// changed. A worker holds the registry while it creates a job's
    /// sessions (a model load can take seconds), so this only tries; a busy
    /// registry keeps the old rate until the next tick.
    fn update_rate(&mut self, info: &VideoInfo) {
        // A saved render can outlive a processor or a change to its declared rate.
        if self.pending_preview.is_none()
            && self.current.is_some_and(|id| self.renders.iter().any(|r| r.id == id && r.archived_frames > 0))
        {
            return;
        }
        let chain = self.chain();
        let key = format!("{}|{chain:?}", info.fps);
        if key == self.rate_key {
            return;
        }
        let source = rational(self.fps);
        // An empty chain declares the source's own rate, so a panel with no
        // processors needs no special case here.
        let rate = match self.registry.try_lock() {
            Ok(registry) => chain_rate(&registry, &chain, self.fps),
            Err(_) => return,
        };
        self.rate_key = key;
        match rate {
            Ok(rate) => {
                self.rate = rate_fps(rate);
                self.retimed = !same_rate(rate, source);
            }
            Err(e) => {
                self.rate = self.fps;
                self.retimed = false;
                self.status = e;
            }
        }
    }
    /// Take what the worker has finished. Runs whether or not the page is
    /// open, so a render outlives a mode switch.
    fn collect(&mut self) {
        let Some(worker) = self.worker.take() else { return };
        self.collect_from(&worker);
        self.worker = Some(worker);
        if !self.busy && let Some(job) = self.queue.pop() {
            self.start_job(job);
        }
    }
    fn collect_from(&mut self, worker: &Worker) {
        {
            while let Ok(event) = worker.rx.try_recv() {
                match event {
                    Event::Frame(g, mut f) if g == self.generation => {
                        f.render = self.rendering;
                        if let Some(r) = self.renders.iter_mut().find(|r| r.id == f.render && !r.thumbed) {
                            r.thumbed = true;
                            r.time = f.pts;
                            self.thumb_uploads.push(ThumbUpload {
                                slot: RENDER_THUMB_SLOT + r.slot,
                                buf: thumbnail(&f.after, f.output),
                            });
                        }
                        self.preview_count += 1;
                        if f.changed { self.changed_count += 1; }
                        if self.render_key != self.frames_key {
                            // The page moved on to another chain or source:
                            // the frame joins its own chain's stash.
                            let key = &self.render_key;
                            let at = self.stash.iter().position(|(k, _)| k == key).unwrap_or_else(|| {
                                self.stash.push((key.clone(), Vec::new()));
                                self.stash.len() - 1
                            });
                            // Newest last, so the budget takes other chains first.
                            let mut entry = self.stash.remove(at);
                            entry.1.retain(|old| old.render != f.render || (old.pts - f.pts).abs() > 0.5 * f.duration);
                            let needed = f.after.len();
                            while !entry.1.is_empty() && Self::frame_bytes(&entry.1) + needed > self.budget {
                                entry.1.remove(0);
                            }
                            self.status = format!("Processed {:.3}s · {:.2}s", f.pts, f.elapsed);
                            self.log_push(LogKind::Info, self.status.clone());
                            entry.1.push(f);
                            entry.1.sort_by(|a, b| a.pts.total_cmp(&b.pts));
                            let held = Self::frame_bytes(&entry.1);
                            Self::trim_stash(&mut self.stash, Self::frame_bytes(&self.frames) + held, self.budget);
                            self.stash.push(entry);
                            continue;
                        }
                        self.frames
                            .retain(|old| old.render != f.render || (old.pts - f.pts).abs() > 0.5 * f.duration);
                        let needed = f.after.len();
                        Self::trim_stash(&mut self.stash, Self::frame_bytes(&self.frames) + needed, self.budget);
                        while !self.frames.is_empty()
                            && self
                                .frames
                                .iter()
                                .map(|f| f.after.len())
                                .sum::<usize>()
                                + needed
                                > self.budget
                        {
                            self.frames.remove(0);
                        }
                        self.status =
                            format!("Processed {:.3}s · {:.2}s", f.pts, f.elapsed);
                        self.log_push(LogKind::Info, self.status.clone());
                        self.frames.push(f);
                        self.frames.sort_by(|a, b| a.pts.total_cmp(&b.pts));
                    }
                    Event::Progress(g, done, total) if g == self.generation => {
                        self.progress = Some((done, total));
                        self.feedback = None;
                        self.status = format!("Preparing temporal context · {done}/{total} frames");
                    }
                    Event::Archived(g, writer) if g == self.generation => {
                        self.publish_render(*writer);
                    }
                    Event::Done(g, result) if g == self.generation => {
                        self.busy = false;
                        self.running = None;
                        self.render_result = Some(result.is_ok());
                        self.render_elapsed = self.busy_since.elapsed();
                        if let Some(render) = self.renders.iter_mut().find(|r| r.id == self.rendering) {
                            render.elapsed = Some(self.render_elapsed);
                        }
                        self.pending = None;
                        self.progress = None;
                        if let Err(e) = result {
                            self.feedback = None;
                            self.render_error = Some(e.clone());
                            self.log_push(LogKind::Error, &e);
                            self.status = e;
                        } else {
                            self.status = if self.changed_count == 0 && self.preview_count > 0 {
                                "Preview complete · no pixels changed. Check processor settings and inputs.".into()
                            } else {
                                format!("Preview ready · {} frames · {} with changed pixels", self.preview_count, self.changed_count)
                            };
                            // The worker's last report can contain diagnostics about
                            // unresolved output. Preserve it after completion too.
                            let latest = worker.live.lock().unwrap().take();
                            if let Some((g, feedback)) = latest && g == self.generation {
                                self.feedback = Some(feedback);
                            }
                            let seconds = self.render_elapsed.as_secs_f64();
                            let rate = if self.preview_count > 0 && seconds > 0.0 {
                                format!(" · {:.2} preview FPS", self.preview_count as f64 / seconds)
                            } else { String::new() };
                            // What the stage last said about its output stays readable.
                            let note = self.feedback.as_ref().map(|f| f.progress.phase.trim())
                                .filter(|note| !note.is_empty()).map_or_else(String::new, |note| format!(" · {note}"));
                            self.log_push(LogKind::Info, format!("{}{note}{rate}", self.status));
                            // More than one frame, with Loop on: play it.
                            let id = self.rendering;
                            let mut mine = self.frames.iter().filter(|f| f.render == id);
                            if self.open && self.current == Some(id) && self.loop_preview && let (Some(first), Some(_)) = (mine.next(), mine.next()) {
                                self.autoplay = Some(first.pts);
                                self.show_rendered = true;
                            }
                        }
                    }
                    _ => {}
                }
            }
            if let Some((g, feedback)) = worker.live.lock().unwrap().take()
                && g == self.generation && self.busy {
                self.status = feedback.status();
                let phase = feedback.frame.as_ref().map_or(feedback.progress.phase.as_str(), |f| f.phase.as_str()).trim();
                let now = (feedback.name.clone(), if phase.is_empty() { "Processing".to_owned() } else { phase.to_owned() });
                if now != self.log_phase {
                    self.log_push(LogKind::Info, format!("{}/{} · {} · {}", feedback.index + 1, feedback.count, now.0, now.1));
                    self.log_phase = now;
                }
                self.feedback = Some(feedback);
            }
        }
    }
    pub fn tick(
        &mut self,
        info: &VideoInfo,
        start: f64,
        end: Option<f64>,
        uploads: &mut Vec<Upload>,
        slot: usize,
    ) {
        if !self.open {
            self.collect();
            self.prune_renders();
            return;
        }
        self.restore_render_history(&info.path);
        self.time = start;
        self.filename = info
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        self.source_codec.clone_from(&info.codec);
        self.duration = info.duration;
        self.fps = info.fps.max(1.0);
        let context = (
            info.path.clone(),
            info.duration.to_bits(),
            Some(self.timeline_revision),
        );
        if self.context.as_ref() != Some(&context) {
            self.context = Some(context);
            self.changed();
        }
        if std::mem::take(&mut self.render_queued) {
            self.request_preview();
        }
        self.update_rate(info);
        if self.picker.is_none() && self.editing.is_none() && self.preset_name.is_none()
            && let Some((span, what)) = self.pending_preview.take() {
            let chain = self.chain();
            if chain.is_empty() && !self.descriptors.is_empty() {
                self.status = "Nothing enabled · switch a processor on to run it".into();
                self.log_push(LogKind::Error, "Nothing enabled · switch a processor on to run it");
            } else if self
                .descriptors
                .iter()
                .enumerate()
                .take(self.chain_focus() + 1)
                .any(|(i, _)| self.enabled[i] && !self.supported[i])
            {
                self.status = "An enabled processor does not support frame previews.".into();
                self.log_push(LogKind::Error, "An enabled processor does not support frame previews.");
            } else if self.worker.is_some() {
                // 0 is the whole segment; 1 an isolated frame; more, that
                // many source frames from the playhead as one stream.
                let status = match span {
                    0 => "Previewing segment · stops at the preview cache limit…".into(),
                    1 => "Previewing current frame through the enabled chain…".into(),
                    _ => format!("Previewing {what} through the enabled chain · stops at the preview cache limit…"),
                };
                // The newest press runs now; one in flight waits its turn.
                self.preempt();
                self.begin_render(start, what);
                let frame = self.source_frame(start);
                let stop = frame + (span as f64 - 0.5) / self.fps;
                self.start_job(Job {
                    id: self.rendering,
                    key: self.render_key.clone(),
                    inputs: self.inputs.clone(),
                    chain,
                    // The source frame under the playhead: a retimed chain
                    // returns every output frame paired with it.
                    target: (span == 1).then_some(frame),
                    info: info.clone(),
                    // Half a frame early, so the exact seek lands on `frame`.
                    start: if span > 1 { (frame - 0.5 / self.fps).max(0.0) } else { self.segment_start },
                    end: if span > 1 { Some(end.map_or(stop, |e| e.min(stop))) } else { end },
                    at: start,
                    expected: if span > 1 {
                        (span as f64 * self.rate / self.fps).round().max(1.0) as usize
                    } else { span },
                    status,
                });
            } else {
                self.status = "No processors installed in this build.".into();
                self.log_push(LogKind::Error, "No processors installed in this build.");
            }
        }
        self.collect();
        self.prune_renders();
        self.tick_fullscreen_bar(info, uploads, slot + 2);
        if let Some(f) = self.shown() {
            uploads.push(Upload {
                idx: slot + 1,
                w: f.output[0],
                h: f.output[1],
                buf: f.after.clone(),
            });
        }
    }
    fn pipeline_header(viewport: PageViewport) -> RectPx {
        rail_section(viewport, HEADER_H + SOURCE_SUMMARY_H + RAIL_PAD_Y, 24.)
    }

    fn pipeline_heading(&self, viewport: PageViewport) -> (usize, Option<RectPx>) {
        let top = HEADER_H + SOURCE_SUMMARY_H;
        let pane = RectPx { x: viewport.panel_x, y: top, w: viewport.panel_width,
            h: Self::actions_top(viewport.size) - top };
        let header = Self::pipeline_header(viewport);
        let count = self.added.iter().filter(|v| **v).count();
        let clear = (count > 0 && self.hovered(pane) && !self.modal_open()).then(||
            crate::app::sidebar_clear(header.x, header.y + header.h / 2., header.w, count));
        (count, clear)
    }

    fn clear_pipeline(&mut self) {
        for (i, added) in self.added.iter().enumerate() {
            if *added {
                self.selected_presets.remove(&self.descriptors[i].id);
                self.saved[i] = defaults(&fields(&self.descriptors[i].settings_schema));
            }
        }
        self.added.fill(false);
        self.enabled.fill(false);
        self.switch_slides.fill(None);
        self.list_scroll = 0.;
        self.autoplay = None;
        self.select(0);
    }

    fn draw_chain_heading(&self, items: &mut Vec<Item>, viewport: PageViewport) {
        let header = Self::pipeline_header(viewport);
        draw_source_summary(items, RectPx { x: viewport.panel_x, y: HEADER_H, w: viewport.panel_width, h: SOURCE_SUMMARY_H },
            self.source, self.source_dims, &self.filename, self.fps, &self.source_codec, self.source_status);
        let (count, clear) = self.pipeline_heading(viewport);
        crate::app::sidebar_heading_reserving(items, header.x, header.y + header.h / 2.,
            header.w, "Pipeline", Some(count),
            if clear.is_some() { crate::app::SIDEBAR_CLEAR_RESERVE } else { 0. });
        if let Some(r) = clear {
            crate::app::draw_sidebar_clear(items, r, "clear", self.hovered(r), true);
        }

    }

    /// The left column as the Sources rail draws it (278:584): a heading
    /// strip, compact processor rows (name, categories, OFF/ON switch) ringed
    /// orange on the focused one, then the folding focused inspector and the
    /// renders pane.
    pub(crate) fn card_pressed(&self) -> bool { self.card_drag.is_some() }

    pub(crate) fn draw_rail_overlay(&self, items: &mut Vec<Item>, viewport: PageViewport) {
        self.draw_rail(items, viewport);
        self.draw_floating_card(items, viewport);
    }

    fn draw_rail(&self, items: &mut Vec<Item>, viewport: PageViewport) {
        let vp = viewport.size;
        if !self.added.iter().any(|x| *x) { self.draw_empty_chain(items, viewport); return; }
        let l = viewport.panel_width;
        let subtle = hex_color(SOURCE_SUBTLE);
        items.push(Item::Rect(RectItem::new(
            RectPx { x: viewport.panel_x, y: HEADER_H, w: l, h: Self::bottom(vp) - HEADER_H },
            hex_color(0x050505),
        )));
        self.draw_chain_heading(items, viewport);
        let list = self.list(viewport);
        let visible = self.visible();
        let button = self.pipeline_button(viewport);
        let top = self.group_top(vp);
        let height = button.y + button.h + GROUP_PAD - top;
        crate::app::draw_sidebar_panel(items, rail_section(viewport, top, height));
        self.draw_pipeline_button(items, button, "Edit Pipeline");
        items.push(Item::Clip(Some(list)));
        let now = Instant::now();
        for &i in &visible {
            if self.floating_card() && i == self.selected { continue; }
            let c = self.animated_card(i, viewport, now);
            if c.y + c.h < list.y || c.y > list.y + list.h { continue; }
            self.draw_processor_card(items, i, c, false);
        }
        items.push(Item::Clip(None));
        if self.descriptors.is_empty() {
            items.push(Item::Text(TextItem { interface: true, valign: VAlign::Middle, max_width: Some(l - 2.0 * RAIL_PAD_X - 24.0),
                ..TextItem::new(viewport.panel_x + RAIL_PAD_X + 12.0, list.y + list.h + 16.0, 11.0, subtle, "No processors in this build") }));
        }
    }
    /// The folding Renders pane below the processor settings:
    /// every Render press still holding frames, newest first — a snapshot,
    /// where and how much, and the chain. A click reopens it (`open_render`),
    /// the bin deletes it; the grip folds the pane.
    fn draw_renders(&self, items: &mut Vec<Item>, viewport: PageViewport) {
        let (grip, pane) = self.detail(viewport.size);
        if grip.h <= 0.0 {
            return;
        }
        if pane.h > 0.0 {
            let over = |r: RectPx| self.hovered(r);
            // Full layout anchored at the top, clipped while it folds.
            items.push(Item::Clip(Some(pane)));
            let list = self.renders_list(viewport);
            crate::app::draw_sidebar_panel(items, list);
            let hy = pane.y + SECTION_HEAD_H / 2.0 + 2.0;
            let clear = self.renders_clear(viewport);
            crate::app::sidebar_heading_reserving(items, pane.x, hy, pane.w, "Previews", Some(self.visible_renders().count()),
                if clear.is_some() { crate::app::SIDEBAR_CLEAR_RESERVE } else { 0. });
            if let Some(r) = clear {
                crate::app::draw_sidebar_clear(items, r, "clear", over(r), !self.clearable_renders().is_empty());
            }
            items.push(Item::Clip(Some(list)));
            if list.h > 0. && self.visible_renders().next().is_none() {
                items.push(Item::Text(TextItem { regular: true, wrap: Some(pane.w - 32.0),
                    ..TextItem::new(pane.x + 16.0, list.y + 20.0, 11.0, WORKSPACE_DIM,
                        "Nothing rendered for this source yet. Click a render to return to its frame, chain and settings.") }));
            }
            let rows = self.render_rows_area(viewport);
            items.push(Item::Clip(Some(rows)));
            for (n, r) in self.visible_renders().rev().enumerate() {
                let row = self.render_row(n, viewport);
                if row.y + row.h < rows.y || row.y > rows.y + rows.h {
                    continue;
                }
                let current = self.current == Some(r.id);
                let hover = over(row) && over(rows);
                let live = self.busy && self.rendering == r.id;
                let queued = self.queue.iter().any(|j| j.id == r.id);
                items.push(Item::Rect(RectItem { radius: 8.0, border_w: if current { 2.0 } else { 0.0 },
                    border_color: hex_color(SOURCE_RING),
                    ..RectItem::new(row, hex_color(if hover && !current { 0x0c0c0c } else { 0x030303 })) }));
                let thumb = RectPx { x: row.x + 5.0, y: row.y + 5.0, w: 60.0, h: 34.0 };
                if r.thumbed {
                    items.push(Item::Thumb { r: thumb, slot: RENDER_THUMB_SLOT + r.slot, radius: 4.0,
                        alpha: 1.0, cover: true, clip_poster: false });
                } else {
                    let amber = hex_color(RENDERING);
                    let pulse = 0.25 + 0.3 * (0.5 + 0.5 * (self.busy_since.elapsed().as_secs_f32() * 4.5).sin());
                    items.push(Item::Rect(RectItem { radius: 4.0, ..RectItem::new(thumb,
                        if live { [amber[0], amber[1], amber[2], pulse] } else { hex_color(0x232323) }) }));
                }
                let bin = Self::render_delete(row);
                let tx = thumb.x + thumb.w + 10.0;
                let width = (bin.x - tx - 4.0).max(1.0);
                let amount = match r.frames {
                    0 => r.what.to_string(),
                    1 => "1 frame".into(),
                    n => format!("{n} frames"),
                };
                let title = format!("{} ({} {amount})", r.chain, clock_label(r.time));
                items.push(Item::Text(TextItem { regular: true, valign: VAlign::Middle, max_width: Some(width),
                    compact_text: Some(r.chain.clone()),
                    ..TextItem::new(tx, row.y + 14.0, 11.0, hex_color(if current || hover { 0xe6e6e6 } else { 0xc0c0c0 }),
                        title) }));
                let elapsed = if live {
                    Some(self.busy_since.elapsed())
                } else if queued {
                    None
                } else {
                    r.elapsed
                };
                // How long it took, and what the whole clip would take at
                // that pace: "35.0s (~5.6hr total)".
                let took = elapsed.map(|e| span_label(e.as_secs_f64()));
                let whole = elapsed.filter(|_| !live && r.frames > 0).map(|e| {
                    let frames = (self.out_duration() * r.rate).round().max(1.0);
                    span_label(e.as_secs_f64() / r.frames as f64 * frames)
                });
                let second = match (live, queued, took, whole) {
                    (true, _, Some(took), _) => format!("Processing… {took}"),
                    (_, true, ..) => "Queued".into(),
                    (_, _, Some(took), Some(whole)) => format!("{took} (~{whole} total)"),
                    (_, _, Some(took), None) => took,
                    _ => String::new(),
                };
                items.push(Item::Text(TextItem { regular: true, valign: VAlign::Middle, max_width: Some(width),
                    ..TextItem::new(tx, row.y + 30.0, 10.0, if live { hex_color(RENDERING) } else { WORKSPACE_DIM }, second) }));
                if live {
                    let track = RectPx { x: tx, y: row.y + row.h - 5.0, w: width, h: 3.0 };
                    items.push(Item::Rect(RectItem { radius: 1.5,
                        ..RectItem::new(track, hex_color(0x303235)) }));
                    if let Some((offset, width)) = self.preview_progress() {
                        let fill = RectPx { x: track.x + track.w * offset, w: track.w * width, ..track };
                        items.push(Item::Rect(RectItem { radius: 1.5,
                            ..RectItem::new(fill, hex_color(RENDERING)) }));
                    }
                }
                draw_icon(items, Icon::Trash, bin.x + bin.w / 2.0, bin.y + bin.h / 2.0,
                    if over(bin) && over(list) { hex_color(0xffffff) } else { WORKSPACE_DIM });
            }
            items.push(Item::Clip(None));
        }
        draw_rail_grip(items, grip, grip.w, self.hovered(grip));
    }
    /// Identity block above the presets in the Process inspector.
    fn draw_info(&self, items: &mut Vec<Item>, vp: (f32, f32)) {
        let pane = self.info(vp);
        if pane.h <= 0.0 || self.descriptors.is_empty() {
            return;
        }
        let i = self.selected;
        let d = &self.descriptors[i];
        let x = pane.x + 20.;
        let tx = x + 32.;
        let width = pane.x + pane.w - tx - 20.;
        items.push(Item::Clip(Some(pane)));
        items.push(Item::FrameIcon { x, y: pane.y + 20., index: PROCESSOR_ICON });
        text(items, tx, pane.y + 24., 13., &d.name, hex_color(SOURCE_INK), width);
        text(items, tx, pane.y + 42., 11., &category_label(&self.categories[i]), hex_color(0xff8d28), width);
        if pane.h > INFO_H {
            let description = self.info_description().map(str::to_owned)
                .or_else(|| self.picker_description().map(|text| {
                    // The catalog carries the full explanation. Its opening sentence
                    // supplies a summary when the plugin declares no description.
                    text.split_inclusive(". ").next().unwrap_or(text).trim().to_owned()
                }))
                .unwrap_or_else(|| input_label(self.capabilities[i]));
            let area = RectPx { x: tx, y: pane.y + 70., w: width, h: pane.h - 101. };
            items.push(Item::Clip(Some(area)));
            items.push(Item::Label(picker::label(description, area, 11., hex_color(0xa3a5a8), picker::MONO_FONT)
                .size(11., 14.).wrap()));
            items.push(Item::Clip(Some(pane)));
        }
        text(items, tx, pane.y + pane.h - if pane.h > INFO_H { 31. } else { 18. }, 10.5, &d.id, hex_color(INSPECTOR_PATH), width);
        items.push(Item::Clip(None));
    }
    fn preview_area(&self, viewport: PageViewport, show_ui: bool) -> RectPx {
        if !show_ui {
            return self.fullscreen_split(viewport.size).map_or(
                RectPx { x: 0., y: 0., w: viewport.size.0, h: viewport.size.1 }, |(r, _)| r);
        }
        let mut area = self.picture_area(viewport);
        if !self.editor_bar && self.active_editor.is_none() {
            // The fit already has 24 points of margin on each edge.
            let inset = (Canvas::new(area).selector_height() + 5. - 24.).min(area.h);
            area.y += inset;
            area.h -= inset;
        }
        area
    }

    /// The canvas with the view buttons resting on the shown picture (the
    /// higher one side by side), at the app's zoom.
    fn selector_board(&self, viewport: PageViewport) -> Canvas {
        let area = self.preview_area(viewport, true);
        let rendered_first = self.show_rendered && self.shown().is_some();
        let cells = if self.comparison == Mode::SideBySide && self.comparing() { 2 } else { 1 };
        let top = (0..cells).map(|i| {
            let (_, base) = self.preview_fit(self.preview_cell(area, i == 1), rendered_first != (i == 1), true);
            crate::canvas::zoomed(base, self.view.0, self.view.1)
        }).reduce(|a, b| if b.y < a.y { b } else { a });
        let board = self.canvas_layout(viewport);
        top.map_or(board, |picture| board.with_picture(picture))
    }
    fn preview_cell(&self, mut area: RectPx, second: bool) -> RectPx {
        if self.comparison == Mode::SideBySide && self.comparing() {
            area.w /= 2.;
            if second { area.x += area.w; }
        }
        area
    }

    fn preview_fit(&self, cell: RectPx, rendered: bool, show_ui: bool) -> ([u32; 2], RectPx) {
        let dims = self.shown().filter(|_| rendered).map_or(self.source_dims, |f| f.output);
        let base = Canvas::new(cell).fit_inset((dims[0], dims[1]), if show_ui { 24. } else { 0. });
        (dims, base)
    }

    pub(crate) fn preview_base(&self, viewport: PageViewport, show_ui: bool, x: Option<f32>) -> ([u32; 2], RectPx) {
        let area = self.preview_area(viewport, show_ui);
        let first = self.preview_cell(area, false);
        let second = x.is_some_and(|x| x >= first.x + first.w) && first.w < area.w;
        self.preview_fit(self.preview_cell(area, second), self.show_rendered != second, show_ui)
    }

    pub(crate) fn actual_zoom(&self, viewport: PageViewport, show_ui: bool, scale: f32) -> Option<f32> {
        let (dims, base) = self.preview_base(viewport, show_ui, None);
        (dims[0] > 0 && base.w > 0.).then(|| dims[0] as f32 / (base.w * scale.max(0.1)))
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_preview(&self, items: &mut Vec<Item>, area: RectPx, slot: usize, view: (f32, (f32, f32)),
        show_ui: bool, settings: &crate::config::Compare, mut draw: impl FnMut(&mut Vec<Item>, CanvasVideo)) {
        let mode = if self.comparing() { self.comparison } else { Mode::Overlay };
        let shown = self.shown();
        let rendered_first = self.show_rendered && shown.is_some();
        let snapshot = shown.and_then(|f| self.renders.iter().find(|r| r.id == f.render));
        let (a, b) = if rendered_first { (slot + 1, self.source) } else { (self.source, slot + 1) };
        for second in [false, true] {
            if second && mode != Mode::SideBySide { break; }
            let cell = self.preview_cell(area, second);
            let (_, base) = self.preview_fit(cell, rendered_first != second, show_ui);
            let picture = crate::canvas::zoomed(base, view.0, view.1);
            let mut video = CanvasVideo::source(if second { b } else { a }, picture);
            let show_format = show_ui && !self.editor_bar && self.active_editor.is_none();
            let tag_space = if matches!(mode, Mode::Overlay | Mode::SideBySide) { 18. } else { 32. };
            let image_area = RectPx { h: (cell.h - tag_space).max(0.), ..cell };
            if show_format {
                items.push(Item::Clip(Some(image_area)));
            } else if mode == Mode::SideBySide {
                items.push(Item::Clip(Some(cell)));
            }
            if !matches!(mode, Mode::SideBySide | Mode::Overlay) {
                video = CanvasVideo::comparison(a, b, picture, mode, self.cursor.0, settings);
            }
            draw(items, video);
            if show_ui && !show_format { continue; }
            if show_format { items.push(Item::Clip(Some(cell))); }
            let rendered = rendered_first != second;
            let composite = !matches!(mode, Mode::Overlay | Mode::SideBySide);
            for row in 0..if composite { 2 } else { 1 } {
                let preview = shown.filter(|_| rendered != (row == 1));
                // A render names its chain as a title ahead of the pill.
                let (title, role, dims, fps, file) = if let Some(frame) = preview {
                    let chain = snapshot.map(|r| r.chain.clone()).filter(|name| !name.is_empty());
                    (chain, "RENDER".into(), frame.output, snapshot.map_or(self.rate, |r| r.rate), None)
                } else {
                    (None, "SOURCE".into(), self.source_dims, self.fps,
                        Some((std::path::Path::new(&self.filename), self.source_codec.as_str())))
                };
                let bounds = if show_ui {
                    let x = picture.x.max(cell.x + 5.);
                    let bottom = picture.y + picture.h;
                    let y = bottom.min(image_area.y + image_area.h) + 3. + row as f32 * 14.;
                    figleaf::Rect::new(x, y, (cell.x + cell.w - x).max(0.), 11.)
                } else { fullscreen_badge_bounds(cell, picture, row) };
                let reason = if preview.is_some() {
                    Some("This preview contains processed frames that must be encoded.")
                } else { self.source_status.reason() };
                items.push(format_badges(bounds, title, role, reason, dims, fps, file));
            }
        }
    }

    /// `view` is the app's shared zoom/center, which the viewer's canvas
    /// applies exactly as the timeline's does.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(&self, items: &mut Vec<Item>, viewport: PageViewport, slot: usize, view: (f32, (f32, f32)), show_ui: bool,
        settings: &crate::config::Compare, draw_video: impl FnMut(&mut Vec<Item>, CanvasVideo)) {
        let vp = viewport.size;
        if !self.open {
            return;
        }
        if !show_ui {
            let viewport = RectPx { x: 0.0, y: 0.0, w: vp.0, h: vp.1 };
            let split = self.fullscreen_split(vp);
            let area = split.map_or(viewport, |(area, _)| area);
            items.push(Item::Clip(Some(viewport)));
            items.push(Item::Rect(RectItem::new(viewport, [0.0, 0.0, 0.0, 1.0])));
            items.push(Item::Clip(Some(area)));
            self.draw_preview(items, area, slot, view, false, settings, |items, video| video.draw(items, false));
            self.draw_fullscreen_bar(items, vp, slot + 2);
            if let Some((_, panel)) = split {
                items.push(Item::Clip(Some(viewport)));
                self.log.draw(items, panel, (!self.dropdown_open()).then_some(self.cursor), &self.log_head(!self.busy), Some(viewport));
            }
            items.push(Item::Clip(None));
            return;
        }
        let r = Self::bounds(vp);
        let right = vp.0 - self.right(vp);
        items.push(Item::Clip(Some(r)));
        items.push(Item::Rect(RectItem::new(r, [0.012, 0.012, 0.012, 1.0])));
        items.push(Item::Rect(RectItem::new(
            RectPx {
                x: right,
                y: 44.0,
                w: vp.0 - right,
                h: r.h,
            },
            hex_color(0x000000),
        )));
        if viewport.panel_visible() { self.draw_rail(items, viewport); }
        let board = self.canvas_layout(viewport);
        board.draw(items, true, |items| {
            self.draw_preview(items, self.preview_area(viewport, true), slot, view, true, settings, draw_video);
            if !self.editor_bar && self.active_editor.is_none() {
                board.clip(items);
                self.selector_board(viewport).draw_selector(items, self.comparison, self.comparing(), (!self.dropdown_open()).then_some(self.cursor));
            }
        });
        items.push(Item::Clip(Some(r)));
        if !self.editor_bar && self.active_editor.is_none() {
            let lengths: Vec<_> = LENGTHS.iter().enumerate().map(|(i, (label, ..))| {
                let r = self.length_button(viewport, i);
                (r, *label, self.length == i, self.hovered(r))
            }).collect();
            crate::canvas::segmented(items, &lengths, true);
            let toggle = self.loop_button(viewport);
            if toggle.w >= 32. {
            let switch = RectPx { x: toggle.x, y: toggle.y + 4., w: 32., h: 16. };
            ui_label(items, switch.x + switch.w + 8., toggle.y + 12., 12., hex_color(0xf4f3ed),
                "Loop On Previews", Align::Left, (toggle.w - switch.w - 8.).max(0.));
            draw_rail_switch(items, switch, if self.loop_preview { 1. } else { 0. });
            }
            let preview = self.preview_button(viewport);
            // While a render runs the button is its Cancel: a plain grey
            // button, so it never reads as another blue Preview.
            let action = if self.busy { crate::canvas::BarAction::Cancel } else { crate::canvas::BarAction::Preview };
            crate::canvas::ButtonBar::action(items, preview, action,
                self.bar_preview_label(), self.hovered(preview), !self.busy && !self.modifies_video());
        }
        self.draw_progress(items, viewport, r);
        if !self.added.iter().any(|v| *v) { items.push(Item::Rect(RectItem::new(self.progress_panel(viewport), [0.0, 0.0, 0.0, 0.72]))); }
        self.draw_transport(items, viewport);
        let t = self.timeline(viewport);
        self.draw_seek_track(items, t, 1.0);
        let canvas = self.viewer(viewport);
        let narrow = t.w < 225.;
        let left = if narrow { canvas.x + 4. } else { t.x };
        let cy = t.y + if narrow { 45. } else { 28. };
        let readout_w = t.x + t.w - left;
        let output = crate::cut::output_time(&self.keeps, self.time);
        ui_label(items, left, cy, 11., hex_color(0xe6e6e6),
            format!("{} / {}", fmt_time(output), fmt_time(self.out_duration())), Align::Left, readout_w * 0.62);
        ui_label(items, t.x + t.w, cy, 10., hex_color(0xa0a0a0),
            format!("FRAME {} / {}", (output * self.rate).round() as i64,
                (self.out_duration() * self.rate).round() as i64),
            Align::Right, readout_w * 0.38);
        crate::app::footer_bar(items, vp);
        if self.right(vp) > 0.0 && self.picker.is_none() { self.draw_settings(items, viewport); }
        self.draw_floating_card(items, viewport);
    }

    /// The seek bar's track, marks, rendering pulse and playhead in `t`,
    /// the same in the page and fullscreen; `alpha` fades all of it.
    fn draw_seek_track(&self, items: &mut Vec<Item>, t: RectPx, alpha: f32) {
        let fade = |c: [f32; 4]| [c[0], c[1], c[2], c[3] * alpha];
        let track = RectPx { y: t.y + 10., h: 8., ..t };
        items.push(Item::Rect(RectItem { radius: 2., ..RectItem::new(track, fade(hex_color(0x303132))) }));
        let at = |pts: f64| t.x + t.w * self.out_fraction(pts);
        // Where the timeline joined two kept ranges: a notch through the track.
        for k in self.keeps.iter().skip(1) {
            items.push(Item::Rect(RectItem::new(RectPx { x: at(k.0) - 0.5, y: t.y + 9.0, w: 1.0, h: 10.0 }, fade(WORKSPACE_DIM))));
        }
        // One mark per render: a tick for a frame, a block for a stretch.
        let spans = self.spans();
        for &(id, from, to) in &spans {
            let (x, end) = (at(from), at(to));
            let colour = if self.current == Some(id) { hex_color(0x2b8cf0) } else { BLUE };
            let single = self.viewing_frames().iter().filter(|f| f.render == id).take(2).count() < 2;
            let mark = if single || end - x < 4.0 {
                RectPx { x: x - 2.0, y: t.y + 6.0, w: 4.0, h: 16.0 }
            } else {
                RectPx { x, y: t.y + 6.0, w: end - x, h: 16.0 }
            };
            items.push(Item::Rect(RectItem { radius: 1.0, ..RectItem::new(mark,
                fade(if single { colour } else { [colour[0], colour[1], colour[2], 0.6] })) }));
        }
        // The frame being rendered: amber, breathing while the worker runs,
        // with the temporal context it is decoding sweeping in from the
        // segment start behind it.
        if self.busy && let Some(pending) = self.pending {
            let phase = self.busy_since.elapsed().as_secs_f32() * 4.5;
            let pulse = 0.45 + 0.55 * (0.5 + 0.5 * phase.sin());
            let amber = hex_color(RENDERING);
            if let Some((done, total)) = self.progress && total > 0 {
                let from = self.segment_start.min(pending);
                let to = (from + done as f64 / self.fps).min(pending);
                items.push(Item::Rect(RectItem::new(
                    RectPx { x: at(from), y: t.y + 12.0, w: (at(to) - at(from)).max(0.0), h: 4.0 },
                    fade([amber[0], amber[1], amber[2], 0.45]),
                )));
            }
            items.push(Item::Rect(RectItem::new(
                RectPx { x: at(pending) - 2.0, y: t.y + 6.0, w: 4.0, h: 16.0 },
                fade([amber[0], amber[1], amber[2], pulse]),
            )));
        }
        let thumb = RectPx { w: track.w.min(14.), ..track };
        let x = (at(self.time) - thumb.w / 2.).clamp(track.x, track.x + track.w - thumb.w);
        items.push(Item::Rect(RectItem { radius: 2.,
            ..RectItem::new(RectPx { x, ..thumb }, fade(hex_color(0x0059ff))) }));
    }

    fn draw_floating_card(&self, items: &mut Vec<Item>, viewport: PageViewport) {
        if self.floating_card() {
            items.push(Item::Clip(None));
            self.draw_processor_card(items, self.selected,
                self.animated_card(self.selected, viewport, Instant::now()), true);
        }
    }
    /// The hovered setting explains itself: its schema `description`, then
    /// the current choice's, wrapped by the renderer to the left of the
    /// settings column so it covers the picture, never another setting.
    fn draw_tooltip(&self, items: &mut Vec<Item>, viewport: PageViewport, clip: RectPx) {
        let vp = viewport.size;
        if self.dropdown.is_some() || self.card_drag.is_some() || self.dragging.is_some() {
            return;
        }
        if let Some((tip, y)) = self.preset_tip(vp) {
            self.push_tip(items, viewport, y, tip.into());
            return;
        }
        if !self.hovered(clip) {
            return;
        }
        let Some((i, f)) = self
            .fields
            .iter()
            .enumerate()
            .find(|(i, _)| hit(self.row(*i, vp), self.cursor.0, self.cursor.1))
        else {
            return;
        };
        if self.editing.as_ref().is_some_and(|(n, _)| *n == i) {
            return;
        }
        let tip=f.tooltip(&self.settings[&f.key]);
        let tip=if let Kind::Number{min,max,..}=f.kind {
            let bounds=format!("Range {}–{} · drag to adjust, click value to type",display_value(&json!(min)),display_value(&json!(max)));
            Some(tip.map_or_else(||bounds.clone(),|tip|format!("{tip}\n\n{bounds}")))
        }else{tip};
        let Some(tip)=tip else{return;};
        self.push_tip(items, viewport, self.row(i, vp).y, tip);
    }
    /// The selected preset's description while the pointer is over its name
    /// (not while the name is being typed), and the y of that field.
    fn preset_tip(&self, vp: (f32, f32)) -> Option<(&str, f32)> {
        let field = self.preset_buttons(vp)[0];
        if self.preset_name.is_some() || !self.hovered(field) {
            return None;
        }
        let preset = self.descriptors.get(self.selected)?.presets.get(self.preset)?;
        let tip = preset.description.trim();
        (!tip.is_empty()).then_some((tip, field.y))
    }
    fn push_tip(&self, items: &mut Vec<Item>, viewport: PageViewport, y: f32, tip: String) {
        let vp = viewport.size;
        let right = if self.picker.is_some() { self.picker_layout(vp).settings.x } else { self.side_rect(vp).x };
        let wrap = (right - viewport.sidebar_width - 40.0).clamp(120.0, 300.0);
        items.push(Item::Text(TextItem {
            interface: true, tooltip:true,
            align: Align::Right,
            wrap: Some(wrap),
            bg: Some(TextBg { radius: 5.0, pad_x: 10.0, pad_y: 8.0, shadow:[0.,0.,0.,0.65],shadow_dy:3., ..TextBg::new(hex_color(0xf4f0dd)) }),
            ..TextItem::new(right - 18.0, y + 8.0, 11.0, hex_color(0x161a1d), tip)
        }));
    }
}
impl Drop for Panel {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(worker) = &self.worker {
            worker.cancel();
        }
    }
}
/// The rail's pill switch, Figma "Processor card · toggle" Switch (143:5040),
/// based on Figma's values: a 32x16 pill, fill FF9D00, a 1px white stroke
/// placed inside the allocated bounds; a 12px white thumb 2px in, with a drop shadow (Y 4,
/// blur 4, black 25%) that the pill clips. Figma only draws the on state;
/// off keeps the grey track and outline the rail had, and the thumb slides.
pub(crate) fn draw_rail_switch(items: &mut Vec<Item>, r: RectPx, position: f32) {
    use figleaf::{Rect, Shadow, Shape, StrokeAlign};
    let frame = Rect::new(r.x, r.y, r.w, r.h);
    items.push(Item::Shape(Shape::rect(frame).radius(17.0)
        .fill(mix(0x34373b, SOURCE_RING, position))
        .stroke(1.0, mix(0xdcdcdc, 0xffffff, position), StrokeAlign::Inside)));
    let d = r.h - 4.0;
    let thumb = Rect::new(r.x + 2.0 + (r.w - d - 4.0) * position, r.y + 2.0, d, d);
    items.push(Item::Shape(Shape::rect(thumb).radius(d / 2.0)
        .fill(hex_color(0xffffff))
        .shadow(Shadow::drop([0.0, 0.0, 0.0, 0.25], [0.0, 4.0], 4.0))
        .clip_rounded(frame, 17.0)));
}
fn display_value(v: &Value) -> String {
    if let Some(n) = v.as_f64() {
        format!("{n:.4}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    } else {
        v.as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| v.to_string())
    }
}
impl Panel {
    /// Five icon squares: previous rendered frame, a frame back, play /
    /// pause, a frame on, next rendered frame — the cut toolbar's step and
    /// keyframe glyphs, a triangle / two bars for the transport. The one
    /// under the pointer names itself beneath the row.
    /// Kept outside the video canvas so zoom/pan cannot cover render feedback.
    /// Shared by the render controls and the active row in the renders pane.
    /// The total bar: rendered frames plus the working frame's share (the
    /// stage's call fraction, placed within the chain), over the frames
    /// asked for. A stage's phase-local percentage never drives it — "Tiles
    /// 12/12" is not a finished frame — so without frame progress a single
    /// frame shows activity until it lands.
    fn render_fraction(&self) -> Option<f32> {
        use abner_processing::progress::{fold, frame_share};
        if !self.busy {
            return self.render_result.filter(|ok| *ok).map(|_| 1.0);
        }
        let share = self.feedback.as_ref().and_then(|f| {
            let frames = f.frame.as_ref().map_or(1, |p| p.frame_count());
            // A temporal batch can produce extra context frames that the preview discards.
            let frames = if self.expected > 0 {
                frames.min((self.expected as u64).saturating_sub(self.preview_count))
            } else { frames };
            f.frame_fraction().map(|x| frame_share(f.index, f.count, x, frames))
        });
        let raw = if self.expected >= 1 {
            if share.is_none() && self.preview_count == 0 { None }
            else { fold(self.preview_count, self.expected as u64, share) }
        } else { share };
        let shown = (raw? as f32).max(self.render_floor.get());
        self.render_floor.set(shown);
        Some(shown)
    }
    /// Offset and width within a live progress bar. Unknown totals use a moving segment.
    pub(crate) fn preview_progress(&self) -> Option<(f32, f32)> {
        if !self.busy { return None; }
        Some(match self.render_fraction() {
            Some(fraction) => (0., fraction),
            None => {
                let travel = 0.5 - 0.5 * (self.busy_since.elapsed().as_secs_f32() * 3.).cos();
                (0.7 * travel, 0.3)
            }
        })
    }

    /// The frame bar under the total: the working stage's steps through its
    /// current call. A one-frame render's total already is that frame, so it
    /// shows only the phase-local fallback there.
    fn frame_bar(&self) -> Option<f32> {
        let f = self.feedback.as_ref().filter(|_| self.busy)?;
        match f.frame_fraction() {
            Some(x) => (self.expected != 1).then_some(x as f32),
            None => f.fraction(),
        }
    }

    /// What the Render Log's header says now, and the render's live line.
    fn log_head(&self, closable: bool) -> crate::render_log::Head {
        use crate::render_log::{AMBER, GREEN, GREY, IDLE};
        let elapsed = if self.busy { self.busy_since.elapsed() } else { self.render_elapsed };
        let failed = !self.busy && self.render_error.is_some();
        // A stretch counts its frames: the stage's own progress restarts on
        // every frame, so the bar shows the whole render instead.
        let many = self.busy && self.expected != 1;
        let fraction = self.render_fraction();
        let phase = if self.busy {
            self.feedback.as_ref().map_or_else(|| self.progress.map_or_else(
                || "Preparing input and processors".into(),
                |(done, total)| format!("Preparing input · {done}/{total} frames")), |f| {
                let work = match (&f.frame, f.progress.total.filter(|t| *t > 0)) {
                    (Some(step), _) => format!("{} {}/{}",
                        if step.phase.trim().is_empty() { "Processing" } else { &step.phase },
                        step.completed.min(step.total), step.total),
                    (None, total) => {
                        let phase = if f.progress.phase.trim().is_empty() { "Processing" } else { &f.progress.phase };
                        total.map_or_else(|| phase.to_string(),
                            |t| format!("{phase} {}/{t}", f.progress.completed.min(t)))
                    }
                };
                format!("{}/{} · {work}", f.index + 1, f.count)
            })
        } else { String::new() };
        let mut line = phase;
        if many {
            let at = self.preview_count as usize + 1;
            line = if self.expected > 1 {
                format!("Frame {} of {} · {line}", at.min(self.expected), self.expected)
            } else { format!("Frame {at} · {line}") };
        }
        if let Some(fraction) = fraction {
            line = format!("{line} · {}", if self.expected > 1 { format!("{:.0}% overall", (fraction * 100.0).floor()) }
                else { format!("{:.0}%", (fraction * 100.0).floor()) });
        }
        let metrics = if self.busy {
            let now = Instant::now();
            let fps = self.feedback.as_ref().and_then(|f| f.rates.output_fps(now))
                .map_or_else(|| "Output FPS —".into(), |fps| format!("{fps:.2} output FPS"));
            // The whole render's time left once the total bar moves; until
            // then, the working phase's own estimate.
            let total_eta = fraction.filter(|f| *f > 0.0 && *f < 1.0)
                .map(|f| elapsed.as_secs_f64() * (1.0 - f as f64) / f as f64);
            let eta = if let Some(seconds) = total_eta { format!("ETA ~{}", remaining_label(seconds)) }
            else { self.feedback.as_ref().and_then(|f| f.rates.eta(&f.progress, now))
                .map_or_else(|| {
                    if self.feedback.as_ref().is_some_and(|f| f.progress.total.is_none_or(|n| n == 0)) {
                        "Stage ETA unavailable".into()
                    } else { "Stage ETA estimating…".into() }
                }, |seconds| format!("Stage ETA ~{}", remaining_label(seconds))) };
            format!("{fps} · {eta}")
        } else { String::new() };
        // One secondary row: the phase, then the rates while there are any.
        if !metrics.is_empty() {
            line = format!("{line} · {metrics}");
        }
        // The lamp: rendering, done, failed, or nothing yet.
        let (lamp, state) = if self.busy {
            (AMBER, self.feedback.as_ref().map_or("Preparing", |f| f.name.as_str()))
        } else {
            match self.render_result {
                Some(true) => (GREEN, "Ready"),
                Some(false) if failed => (RENDER_ERROR, "Failed"),
                Some(false) => (GREY, "Stopped"),
                None => (IDLE, ""),
            }
        };
        let state = if state.is_empty() { String::new() }
            else if self.busy || self.render_result.is_some() { format!("{state} · {:.1}s", elapsed.as_secs_f64()) }
            else { state.into() };
        crate::render_log::Head { lamp, state, failed, fraction, step: self.frame_bar(),
            live: self.busy.then_some((elapsed.as_secs_f64(), line)), closable, copyable: true, tools: 0.0 }
    }
    /// The Render Log pane under the transport. `outer` is the clip in
    /// force, put back after the rows' own.
    fn draw_progress(&self, items: &mut Vec<Item>, viewport: PageViewport, outer: RectPx) {
        let r = self.progress_panel(viewport);
        if r.h <= 0.0 { return; }
        self.log.draw(items, r, (!self.dropdown_open()).then_some(self.cursor), &self.log_head(true), Some(outer));
    }
    fn draw_transport(&self, items: &mut Vec<Item>, viewport: PageViewport) {
        let transport = self.transport(viewport);
        for (button, b) in transport.buttons() {
            // Bare glyphs, as the reference draws them: no box, the hover
            // lifts the ink to white and names the control beneath.
            let hover = self.hovered(b);
            let (cx, cy) = (b.x + b.w / 2., b.y + b.h / 2.);
            if button == PreviewButton::PlayPause {
                let d = b.w.min(32.);
                let circle = RectPx { x: cx - d / 2., y: cy - d / 2., w: d, h: d };
                items.push(Item::Rect(RectItem { radius: 16., ..RectItem::new(circle, hex_color(0x1580de)) }));
            }
            if button == PreviewButton::PlayPause && self.playback {
                for dx in [-4.5, 1.] {
                    items.push(Item::Rect(RectItem { radius: 0.75,
                        ..RectItem::new(RectPx { x: cx + dx, y: cy - 6., w: 3.5, h: 12. }, hex_color(0xffffff)) }));
                }
            } else {
                let (index, dx, dy) = match button {
                    PreviewButton::Previous => (33, -8., -7.),
                    PreviewButton::StepBack => (34, -6., -6.),
                    PreviewButton::PlayPause => (35, -4.5, -6.),
                    PreviewButton::StepForward => (36, -6., -6.),
                    PreviewButton::Next => (37, -8., -7.),
                };
                items.push(Item::PaintedFrameIcon { x: cx + dx, y: cy + dy, index,
                    tint: hover.then(|| hex_color(0xffffff)), opacity: 1. });
            }
            if hover && self.timeline(viewport).w >= 225. {
                let name = match button {
                    PreviewButton::Previous => "Prev rendered",
                    PreviewButton::StepBack => "Frame back",
                    PreviewButton::PlayPause if self.playback => "Pause",
                    PreviewButton::PlayPause => "Play",
                    PreviewButton::StepForward => "Frame forward",
                    PreviewButton::Next => "Next rendered",
                };
                // Under the row from its left edge: the buttons sit too close
                // to the time readout for a label centred on each.
                let x = transport.x;
                ui_label(items, x, b.y + b.h + 9.0, 10.0, WORKSPACE_DIM, name, Align::Left,
                    (self.timeline(viewport).x - x - 10.0).max(1.0));
            }
        }
    }

}
fn hit(r: RectPx, x: f32, y: f32) -> bool {
    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}
fn text(items: &mut Vec<Item>, x: f32, y: f32, size: f32, s: &str, color: [f32; 4], width: f32) {
    let mut t = TextItem::new(x, y, size, color, s);
    t.max_width = Some(width.max(1.0));
    items.push(Item::Text(t));
}


/// Attach to the label so placement uses the renderer's font metrics.
fn set_caret(items: &mut [Item], cursor: &crate::text_edit::Cursor) {
    if let Some(Item::Text(text)) = items.last_mut() {
        cursor.show(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Existing interaction tests exercise an already assembled, bypassed chain.
    fn populated(registry: Registry) -> Panel {
        let mut p = Panel::new(registry);
        p.added.fill(true);
        p
    }
    #[test]
    fn setting_controls_paint_within_their_allocated_width() {
        let p = populated(registry());
        for width in [110.0, 210.0, 258.0] {
            let row = RectPx { x: 30.0, y: 20.0, w: width, h: 36.0 };
            let (start, span) = slider_span(row);
            for position in [0.0, 0.5, 1.0] {
                let cx = start + span * position;
                assert!(cx - SLIDER_HOVER_RADIUS >= row.x);
                assert!(cx + SLIDER_HOVER_RADIUS <= row.x + row.w);
                assert!((p.slider_fraction(row, cx) - f64::from(position)).abs() < 1e-6);

                let r = RectPx { x: row.x + row.w - 32.0, y: row.y + 2.0, w: 32.0, h: 16.0 };
                let mut items = Vec::new();
                draw_rail_switch(&mut items, r, position);
                for item in &items {
                    let Item::Shape(shape) = item else { panic!("expected switch shape") };
                    let mut layers = Vec::new();
                    shape.layers(&mut layers);
                    for layer in layers {
                        // The thumb shadow is explicitly clipped to the track.
                        let bounds = layer.clip.map_or_else(|| layer.extent(), |clip| clip.rect);
                        assert!(bounds.x >= r.x && bounds.x + bounds.w <= r.x + r.w,
                            "switch paints beyond allocated width: {bounds:?}");
                        assert!(bounds.y >= r.y && bounds.y + bounds.h <= r.y + r.h,
                            "switch paints beyond allocated height: {bounds:?}");
                    }
                }
            }
        }
    }
    #[test]
    fn switches_reverse_without_jumping_and_stop_redrawing() {
        let mut p = populated(registry());
        p.enter();
        let vp = (1280.0, 800.0);
        let viewport = PageViewport::new(vp, true);
        let card = Panel::card_switch(p.card(0, viewport));
        p.click(card.x + 5.0, card.y + 5.0, viewport);
        assert!(p.enabled[0] && p.animating());
        let half = Instant::now() - Duration::from_secs_f32(SWITCH_SLIDE_S / 2.0);
        p.switch_slides[0].as_mut().unwrap().at = half;
        let previous = p.switch_slides[0].unwrap();
        let before = previous.position(true, half + Duration::from_secs_f32(SWITCH_SLIDE_S / 2.0));
        assert!(before > 0.5 && before < 1.0);
        p.click(card.x + 5.0, card.y + 5.0, viewport);
        assert!(!p.enabled[0]);
        let reversed = p.switch_slides[0].unwrap();
        assert_eq!(reversed.from, previous.position(true, reversed.at));
        assert_eq!(reversed.position(false, reversed.at), reversed.from);
        p.switch_slides[0].as_mut().unwrap().at = Instant::now() - Duration::from_secs_f32(SWITCH_SLIDE_S + 0.01);
        assert_eq!(p.switch_position(0, Instant::now()), 0.0);
        assert!(!p.animating());
        p.toggle_enabled(0);
        p.close();
        assert!(!p.animating(), "hidden controls never keep the loop hot");
    }
    #[test]
    fn pipeline_and_renders_clear_only_the_hovered_pane() {
        let mut p = populated(registry());
        p.enter();
        p.toggle_enabled(0);
        let viewport = PageViewport::new((1280., 800.), true);
        let (_, pane) = p.detail(viewport.size);
        p.pointer(pane.x + pane.w / 2., pane.y + pane.h / 2., viewport);
        let mut items = Vec::new();
        p.draw_renders(&mut items, viewport);
        assert!(items.iter().any(|i| matches!(i, Item::Text(t) if t.text == "clear" && t.color == hex_color(0x5a5a5a))));
        p.begin_render(0., "frame");
        let card = p.card(0, viewport);
        p.pointer(card.x + 2., card.y + 2., viewport);
        let clear = p.pipeline_heading(viewport).1.unwrap();
        assert!(p.renders_clear(viewport).is_none());
        let (_, pane) = p.detail(viewport.size);
        p.pointer(pane.x + 2., pane.y + 2., viewport);
        assert!(p.pipeline_heading(viewport).1.is_none());
        assert!(p.renders_clear(viewport).is_some());
        p.pointer_left();
        assert!(p.pipeline_heading(viewport).1.is_none() && p.renders_clear(viewport).is_none());
        p.pointer(clear.x + 2., clear.y + 2., viewport);
        assert!(p.click(clear.x + 2., clear.y + 2., viewport));
        assert!(p.visible().is_empty() && p.export_setup().1.is_empty());
        assert_eq!(p.visible_renders().count(), 1);
        let edit = p.pipeline_button(viewport);
        assert!(p.click(edit.x + 2., edit.y + 2., viewport) && p.modal_open());
    }

    #[test]
    fn switching_a_stage_off_and_on_keeps_its_rendered_frames() {
        let mut p = populated(registry());
        p.enter();
        p.toggle_enabled(0);
        p.frames = vec![mark(0.0), mark(1.0)];
        p.toggle_enabled(0);
        assert!(p.frames.is_empty(), "the stage-off chain has no renders of its own");
        p.toggle_enabled(0);
        assert_eq!(p.frames.len(), 2, "back on: the same chain's frames return");
        p.settings["$probe"] = json!(1);
        p.changed();
        assert!(p.frames.is_empty(), "new settings never show the old pixels");
        p.settings.as_object_mut().unwrap().remove("$probe");
        p.changed();
        assert_eq!(p.frames.len(), 2, "settings put back are the same chain again");
        p.set_budget(16 * 2);
        p.settings["$probe"] = json!(2);
        p.changed();
        p.frames = vec![mark(0.0), mark(1.0)];
        p.changed();
        assert!(p.stash.is_empty(), "the stash shares the preview budget, oldest out");
        p.settings.as_object_mut().unwrap().remove("$probe");
        p.changed();
        assert!(p.frames.is_empty(), "evicted chains render afresh");
        assert_eq!(p.stash.len(), 1);
    }
    #[test]
    fn renders_restore_their_chain_cycle_loop_and_delete() {
        let mut r = Registry::default();
        r.register(Box::new(Named("example.a"))).unwrap();
        r.register(Box::new(Named("example.b"))).unwrap();
        let mut p = populated(r);
        p.enter();
        // What the worker's frames do on arrival: stamped with the render.
        let deliver = |p: &mut Panel, from: f64, n: usize| {
            for k in 0..n {
                let mut f = mark(from + k as f64 / 24.0);
                f.render = p.rendering;
                p.frames.push(f);
            }
            p.prune_renders();
        };
        p.toggle_enabled(0);
        p.settings["strength"] = json!(0.8);
        p.changed();
        p.begin_render(1.0, "frame");
        deliver(&mut p, 1.0, 1);
        let first = p.rendering;
        // A second render through another chain: b on, focused and moved first.
        p.select(1);
        p.toggle_enabled(1);
        p.move_selected(-1);
        p.length = 1;
        let viewport = PageViewport::new((1280., 800.), true);
        let toggle = p.loop_button(viewport);
        assert!(p.loop_preview);
        p.click(toggle.x + 4., toggle.y + 12., viewport);
        p.request_preview();
        assert!(!p.loop_preview, "requesting a preview respects the switch");
        let toggle = p.loop_button(viewport);
        p.click(toggle.x + toggle.w - 16., toggle.y + 12., viewport);
        assert!(p.loop_preview);
        p.begin_render(2.0, "5 frames");
        deliver(&mut p, 2.0, 5);
        let second = p.rendering;
        assert_eq!(p.renders.iter().map(|r| r.frames).collect::<Vec<_>>(), [1, 5]);
        assert_eq!(p.spans().len(), 1, "five frames are one mark on the seekbar");
        let (from, to) = p.loop_range().unwrap();
        assert!(from == 2.0 && to > 2.0 + 4.0 / 24.0 && to < 2.0 + 5.0 / 24.0);
        // Reopening the first puts the order, switches, settings, focus and
        // playhead back, and its frame returns with the chain.
        p.seek = None;
        p.open_render(first);
        assert_eq!(p.descriptors[0].id, "example.a");
        assert_eq!(p.enabled, [true, false]);
        assert_eq!(p.selected, 0);
        assert_eq!(p.settings["strength"], json!(0.8));
        assert_eq!(p.seek, Some(1.0));
        assert_eq!((p.frames.len(), p.current), (1, Some(first)));
        assert!(p.loop_range().is_none(), "one frame has nothing to loop");
        // ` wraps from the oldest to the newest; a looping stretch plays.
        assert!(p.key(Key::Char('`')));
        assert_eq!(p.current, Some(second));
        assert_eq!(p.descriptors[0].id, "example.b");
        assert_eq!(p.enabled, [true, true]);
        assert_eq!(p.frames.len(), 5);
        assert_eq!(p.take_autoplay(), Some(2.0));
        p.delete_render(second);
        assert!(p.frames.is_empty() && p.current.is_none());
        assert_eq!(p.renders.len(), 1);
        // The heading's Clear takes every finished render of this source,
        // and leaves one that is still rendering.
        p.begin_render(3.0, "frame");
        deliver(&mut p, 3.0, 1);
        p.begin_render(4.0, "frame");
        p.busy = true;
        let running = p.rendering;
        assert_eq!(p.clearable_renders().len(), 2);
        p.clear_renders();
        assert_eq!(p.renders.iter().map(|r| r.id).collect::<Vec<_>>(), [running]);
        assert!(p.busy && p.cancel.check().is_ok());
        assert_eq!(p.status, "Cleared 2 renders");
        p.delete_render(running);
        p.begin_render(1.0, "frame");
        deliver(&mut p, 1.0, 1);
        let first = p.rendering;
        // A render whose frames are gone leaves the list.
        p.open_render(first);
        p.frames.clear();
        p.prune_renders();
        assert!(p.renders.is_empty());
    }
    #[test]
    fn reopening_a_clip_restores_saved_previews_and_deletion_survives_restart() {
        let fixture = crate::native_decode_tests::Fixture::new();
        let info = crate::probe::probe(&fixture.path).unwrap();
        let open = |owner| {
            let mut p = Panel::with_presets(registry(), None);
            p.disk.root = Some(fixture.dir.join("cache"));
            p.input_owner(owner);
            p.enter();
            p.tick(&info, 0., None, &mut vec![], 1);
            p
        };
        let mut p = open(11);
        p.added[0] = true;
        p.toggle_enabled(0);
        p.settings["strength"] = json!(0.75);
        p.changed();
        p.length = 1; // five source frames
        p.render_frame();
        p.tick(&info, 0., None, &mut vec![], 1);
        let deadline = Instant::now() + Duration::from_secs(10);
        while p.busy && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
            p.tick(&info, 0., None, &mut vec![], 1);
        }
        assert_eq!(p.render_result, Some(true), "{}", p.status);
        let original: Vec<_> = p.frames.iter().map(|f| (f.pts, f.after.clone())).collect();
        assert_eq!(original.len(), 5);
        drop(p);
        let mut p = open(203);
        let r = p.visible_renders().next().unwrap();
        assert_eq!(r.frames, 5);
        assert!(r.thumbed && !p.thumb_uploads.is_empty());
        assert!(p.frames.is_empty() && p.stash.is_empty());
        let id = r.id;
        p.open_render(id);
        assert_eq!(p.current, Some(id));
        assert_eq!(p.settings["strength"], json!(0.75));
        for (pts, pixels) in original {
            p.time = pts;
            assert_eq!(p.shown().unwrap().after, pixels);
        }
        std::fs::create_dir(fixture.dir.join("other")).unwrap();
        let copy = fixture.dir.join("other/gradient.mov");
        std::fs::copy(&fixture.path, &copy).unwrap();
        p.input_owner(204);
        p.restore_render_history(&copy);
        assert_eq!(p.visible_renders().count(), 0);
        p.input_owner(203);
        p.restore_render_history(&fixture.path);
        assert_eq!(p.visible_renders().count(), 1);
        p.delete_render(id);
        drop(p);
        assert_eq!(open(501).visible_renders().count(), 0);
    }

    #[test]
    fn preview_archives_ignore_partial_writes_corruption_and_replaced_sources() {
        let fixture = crate::native_decode_tests::Fixture::new();
        let mut p = Panel::default();
        p.disk.root = Some(fixture.dir.join("previews"));
        p.restore_render_history(&fixture.path);
        p.begin_render(0., "frame");
        let snapshot = p.renders[0].clone();
        let path = snapshot.archive.clone().unwrap();
        {
            let mut writer = preview_disk::Writer::new(snapshot.clone()).unwrap();
            writer.frame(&mark(0.)).unwrap();
            assert!(!path.exists());
        }
        assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 0);
        let mut writer = preview_disk::Writer::new(snapshot).unwrap();
        writer.frame(&mark(0.)).unwrap();
        writer.finish().unwrap();
        p.publish_render(writer);
        assert!(path.is_file());
        std::fs::write(path.with_file_name("invalid.preview"), b"truncated").unwrap();
        let mut fresh = Panel::default();
        fresh.disk.root = p.disk.root.clone();
        fresh.restore_render_history(&fixture.path);
        assert_eq!(fresh.visible_renders().count(), 1);
        std::fs::write(&fixture.path, b"replacement").unwrap();
        fresh.input_owner(2);
        fresh.restore_render_history(&fixture.path);
        assert_eq!(fresh.visible_renders().count(), 0);
    }

    #[test]
    fn render_history_only_lists_and_opens_the_focused_source() {
        let mut registry = Registry::default();
        registry.register(Box::new(Named("example.a"))).unwrap();
        let mut p = populated(registry);
        p.enter();
        p.toggle_enabled(0);
        let render = |p: &mut Panel, owner, time| {
            p.input_owner(owner);
            p.begin_render(time, "frame");
            let id = p.rendering;
            let mut frame = mark(time);
            frame.render = id;
            p.frames.push(frame);
            p.prune_renders();
            id
        };
        let first = render(&mut p, 10, 1.);
        let second = render(&mut p, 20, 2.);
        let third = render(&mut p, 10, 3.);
        assert_eq!(p.visible_renders().map(|r|r.id).collect::<Vec<_>>(),[first,third]);
        p.cycle_render(1);
        assert_eq!(p.current,Some(first));
        p.cycle_render(1);
        assert_eq!(p.current,Some(third));
        p.renders_scroll=100.;
        p.input_owner(20);
        assert_eq!(p.renders_scroll,0.);
        assert!(p.current.is_none());
        p.open_render(first);
        assert!(p.current.is_none(),"stale foreign IDs cannot reopen a source");
        p.cycle_render(1);
        assert_eq!(p.current,Some(second));
        p.time=p.take_seek().unwrap();
        assert_eq!(p.shown().unwrap().render,second,"refocusing restores cached pixels");
        let vp=(1280.,800.);
        let viewport = PageViewport::new(vp, true);
        let row=p.render_row(0,viewport);
        let list=p.renders_list(viewport);
        assert_eq!(row.y - list.y, row.x - list.x);
        assert!(row.y > list.y);
        p.click(row.x+8.,row.y+8.,viewport);
        assert_eq!(p.current,Some(second),"clicks use filtered row indices");
        let bin=Panel::render_delete(row);
        p.click(bin.x+2.,bin.y+2.,viewport);
        assert!(p.visible_renders().next().is_none());
        assert_eq!(p.renders.len(),2,"deleting a visible row preserves other sources");
        p.input_owner(30);
        p.cycle_render(1);
        assert!(p.current.is_none());
        let mut items=vec![];
        p.draw_renders(&mut items,viewport);
        assert_eq!(p.renders_list(viewport).h, 0., "empty history leaves the inspector room for its settings");
        p.input_owner(10);
        p.open_render(first);
        p.time=p.take_seek().unwrap();
        assert_eq!(p.shown().unwrap().render,first);
    }
    #[test]
    fn actual_zoom_matches_displayed_upscaled_pixels() {
        let mut panel = Panel::default();
        panel.open = true;
        panel.source_dims = [1920, 1080];
        panel.fps = 29.97;
        panel.filename = "sample.mkv".into();
        panel.source_codec = "h264".into();
        panel.rate = 59.94;
        let mut preview = mark(0.0);
        preview.output = [3840, 2160];
        panel.frames.push(preview);
        let vp = (1280.0, 800.0);
        let viewport = PageViewport::new(vp, true);
        for show_ui in [true, false] {
            for scale in [1.0, 2.0] {
                for rendered in [true, false] {
                    panel.show_rendered = rendered;
                    let zoom = panel.actual_zoom(viewport, show_ui, scale).unwrap();
                    let mut items = Vec::new();
                    panel.draw(&mut items, viewport, 1, (zoom, (0.5, 0.5)), show_ui, &crate::config::Config::default().compare, |items, video| video.draw(items, true));
                    let picture = items.iter().find_map(|item| match item {
                        Item::Video { r, p0: 0.0, .. } => Some(r), _ => None,
                    }).unwrap();
                    let expected = if rendered { ["ENCODE", "4K", "59.9FPS", "", ""] }
                        else { ["COPY", "1080P", "29.9FPS", "H264", "MKV"] };
                    assert!(items.iter().any(|item| matches!(item, Item::SourceFormatTags { bounds, labels, .. }
                        if (!show_ui || bounds.x >= viewport.sidebar_width) && labels == &expected)));
                    let expected = if rendered { 3840.0 } else { 1920.0 };
                    assert!((picture.w * scale - expected).abs() < 0.01);
                }
            }
        }
        panel.frames.clear();
        panel.source_status = ClipStatus::Encode("Crop edits require rendering");
        for show_ui in [true, false] {
            let mut items = Vec::new();
            panel.draw(&mut items, viewport, 1, (1., (0.5, 0.5)), show_ui, &crate::config::Config::default().compare,
                |items, video| video.draw(items, true));
            let badges: Vec<_> = items.iter().filter_map(|item| match item {
                Item::SourceFormatTags { labels, encode_reason, .. } => Some((&labels[0], *encode_reason)),
                _ => None,
            }).collect();
            assert!(!badges.is_empty());
            assert!(badges.iter().all(|(tag, reason)| *tag == "ENCODE" && *reason == panel.source_status.reason()));
        }
        panel.show_rendered = true;
        let fallback = panel.actual_zoom(viewport, true, 2.0);
        panel.show_rendered = false;
        assert_eq!(fallback, panel.actual_zoom(viewport, true, 2.0));
    }

    #[test]
    fn fullscreen_preview_covers_header_and_omits_panel_controls() {
        let mut panel = populated(Registry::default());
        panel.open = true;
        panel.source_dims = [720, 720];
        panel.source = 2;
        let mut items = Vec::new();
        panel.draw(&mut items, PageViewport::new((1920.0, 1080.0), true), 3, (1.0, (0.5, 0.5)), false, &crate::config::Config::default().compare, |items, video| video.draw(items, true));
        assert_eq!(items.len(), 6);
        assert!(matches!(&items[1], Item::Rect(r) if r.r.x == 0.0 && r.r.y == 0.0 && r.r.h == 1080.0));
        assert!(matches!(&items[3], Item::Video { a: 2, r, .. } if r.y == 0.0 && r.h == 1080.0));
        assert!(matches!(items.last(), Some(Item::Clip(None))));
        // While a render runs the log takes the black beside this square
        // picture, which keeps its full height.
        panel.busy = true;
        panel.log_push(LogKind::Info, "working");
        let (area, log) = panel.fullscreen_split((1920.0, 1080.0)).unwrap();
        assert!(area.h == 1080.0 && log.x >= area.x + area.w && log.x + log.w <= 1920.0);
        let mut items = Vec::new();
        panel.draw(&mut items, PageViewport::new((1920.0, 1080.0), true), 3, (1.0, (0.5, 0.5)), false, &crate::config::Config::default().compare, |items, video| video.draw(items, true));
        assert!(items.iter().any(|i| matches!(i, Item::Video { r, .. } if r.h == 1080.0 && r.x + r.w <= log.x)));
        assert!(items.iter().any(|i| matches!(i, Item::Text(t) if t.text == "working")));
        assert!(panel.scroll_fullscreen(10.0, (log.x + 80.0, log.y + 80.0), (1920.0, 1080.0)));
        panel.busy = false;
        assert!(panel.fullscreen_split((1920.0, 1080.0)).is_none(), "only during a render");
    }

    #[test]
    fn schema_defaults_do_not_invent_optional_values() {
        let f = fields(
            &json!({"properties":{"path":{"type":"string"},"amount":{"type":"number","minimum":0,"maximum":1,"default":0.4},"mode":{"enum":["a","b"],"default":"b"},"mask":{"type":"object"}}}),
        );
        assert_eq!(defaults(&f), json!({"amount":0.4,"mode":"b"}));
        assert!(matches!(
            f.iter().find(|f| f.key == "mask").unwrap().kind,
            Kind::Unsupported
        ));
    }
    #[test]
    fn property_order_places_fields_before_unordered_ones() {
        let f = fields(&json!({"properties":{
            "amount":{"type":"boolean","propertyOrder":2},
            "blur":{"type":"boolean"},
            "aux":{"type":"boolean"},
            "mode":{"type":"boolean","propertyOrder":1}}}));
        let keys: Vec<_> = f.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(keys, ["mode", "amount", "aux", "blur"]);
    }
    #[test]
    fn numeric_controls_clamp_and_keep_integer_types() {
        assert_eq!(numeric(1.0, 4.0, true, 0.5), json!(3));
        assert_eq!(numeric(-1.0, 1.0, false, 2.0), json!(1.0));
        assert_eq!(numeric(-1.0, 1.0, false, -2.0), json!(-1.0));
    }
    #[test]
    fn text_edit_can_restore_discovery_and_reject_invalid_numbers() {
        let s = json!({"properties":{"file":{"type":"string"},"n":{"type":"integer","minimum":0}},"required":["n"]});
        let f = fields(&s);
        assert_eq!(text_value(&f[0], &s, "").unwrap(), None);
        assert!(text_value(&f[1], &s, "1.2").is_err());
        assert!(text_value(&f[1], &s, "-1").is_err());
        assert_eq!(text_value(&f[1], &s, "8").unwrap(), Some(json!(8)));
    }
    /// With timeline cuts the transport is the OUTPUT: its length is what is
    /// kept, a click maps through the cut, and a step crosses it.
    #[test]
    fn transport_spans_the_timelines_output() {
        let mut p = Panel::default();
        p.enter();
        p.duration = 60.0;
        p.fps = 30.0;
        p.rate = 30.0;
        p.keeps = vec![(0.0, 10.0), (30.0, 60.0)];
        let track = p.timeline(PageViewport::new((1280.0, 800.0), true));
        assert_eq!(p.out_duration(), 40.0);
        // A quarter of the way in is the join; the half is 10 s past it.
        assert!((p.pointer_time(track.x + track.w * 0.5, track) - 40.0).abs() < 1e-6);
        assert!((p.pointer_time(track.x + track.w * 0.2, track) - 8.0).abs() < 1e-6);
        assert!((p.out_fraction(40.0) - 0.5).abs() < 1e-6);
        assert_eq!(p.out_fraction(20.0), 0.25, "removed material sits on the join");
        p.time = 10.0 - 1.0 / 30.0;
        p.step(1);
        assert!((p.take_seek().unwrap() - 30.0).abs() < 1e-6);
        p.time = 30.0;
        p.step(-1);
        assert!((p.take_seek().unwrap() - (10.0 - 1.0 / 30.0)).abs() < 1e-6);
        assert_eq!(p.kept_time(60.0, true), 60.0 - 1.0 / 30.0);
    }
    #[test]
    fn seekbar_seeks_frames_between_previews_and_selects_exact_markers() {
        let mut p = Panel::default();
        p.enter();
        p.duration = 60.0;
        p.fps = 30.0;
        p.rate = 60.0;
        p.frames = vec![mark(5.123), mark(40.127)];
        let vp = (1280.0, 800.0);
        let viewport = PageViewport::new(vp, true);
        let track = p.timeline(viewport);
        let x = |time: f64| track.x + track.w * (time / p.duration) as f32;
        let (gap, marker, drag) = (x(20.0), x(40.127), x(30.0));
        let y = track.y + 12.0;
        assert!(p.click(gap, y, viewport));
        let target = p.take_seek().unwrap();
        assert!((target - 20.0).abs() <= 1.0 / p.rate);
        p.time = target;
        assert!(p.shown().is_none(), "uncached positions must show the source");
        p.release();
        assert!(p.click(marker + 1.0, y, viewport));
        assert_eq!(p.take_seek(), Some(40.127));
        p.time = 40.127;
        assert_eq!(p.shown().unwrap().pts, p.time);
        assert!(p.pointer(drag, y, viewport));
        let target = p.take_seek().unwrap();
        assert!((target - 30.0).abs() <= 1.0 / p.rate);
        p.time = target;
        assert!(p.shown().is_none());
        p.release();
        assert_eq!(p.pointer_time(track.x + track.w, track), 60.0 - 1.0 / 60.0);
    }
    #[test]
    fn a_new_render_runs_first_and_the_interrupted_one_waits_in_the_queue() {
        let fixture = crate::native_decode_tests::Fixture::new();
        let info = crate::probe::probe(&fixture.path).unwrap();
        let (tx, rx) = mpsc::sync_channel(8);
        let mut p = Panel::default();
        p.open = true;
        p.worker = Some(Worker {
            active: Arc::new(Mutex::new(Vec::new())),
            mailbox: Arc::new((Mutex::new(Mailbox { pending: None, stop: false, release: false }), Condvar::new())),
            rx,
            live: LiveProgress::default(),
        });
        let mut uploads = vec![];
        p.tick(&info, 0.0, None, &mut uploads, 1);
        p.request_preview();
        p.tick(&info, 0.0, None, &mut uploads, 1);
        let (first, token) = (p.rendering, p.cancel.clone());
        assert!(p.busy && p.queue.is_empty());
        // A second press takes the worker; the first waits.
        p.request_preview();
        p.tick(&info, 0.1, None, &mut uploads, 1);
        let second = p.rendering;
        assert!(token.check().is_err(), "the interrupted run stops");
        assert!(p.busy && second != first);
        assert_eq!(p.queue.iter().map(|j| j.id).collect::<Vec<_>>(), [first]);
        assert_eq!(p.renders.len(), 2, "both stay in the pane");
        // A third: the newest runs, the others keep their order behind it.
        p.request_preview();
        p.tick(&info, 0.2, None, &mut uploads, 1);
        let third = p.rendering;
        assert_eq!(p.queue.iter().map(|j| j.id).collect::<Vec<_>>(), [first, second]);
        // Each finish hands the worker to the most recent one waiting.
        tx.send(Event::Frame(p.generation, mark(0.2))).unwrap();
        tx.send(Event::Done(p.generation, Ok(()))).unwrap();
        p.tick(&info, 0.2, None, &mut uploads, 1);
        assert!(p.busy && p.rendering == second);
        assert_eq!(p.renders.len(), 3);
        // Cancel stops the running one only; the bin takes one off the queue.
        p.cancel_preview();
        p.tick(&info, 0.2, None, &mut uploads, 1);
        assert!(p.busy && p.rendering == first && p.queue.is_empty());
        assert_eq!(p.renders.iter().map(|r| r.id).collect::<Vec<_>>(), [first, third]);
        let (request, _) = p.worker.as_ref().unwrap().mailbox.0.lock().unwrap().pending.take().unwrap();
        assert_eq!((request.generation, request.target), (p.generation, Some(0.0)),
            "it is submitted again as it was first asked for");
    }
    #[test]
    fn saved_previews_remain_viewable_while_another_render_runs() {
        let fixture = crate::native_decode_tests::Fixture::new();
        let info = crate::probe::probe(&fixture.path).unwrap();
        for changed_inputs in [false, true] {
            let mut p = populated(registry());
            p.enter();
            p.toggle_enabled(0);
            let (tx,rx) = mpsc::sync_channel(8);
            p.worker = Some(Worker {
                active: Arc::new(Mutex::new(Vec::new())),
                mailbox: Arc::new((Mutex::new(Mailbox { pending:None,stop:false,release:false }),Condvar::new())),
                rx, live:LiveProgress::default(),
            });
            let mut uploads=vec![];
            p.tick(&info,0.,None,&mut uploads,1);
            p.rate=24.;
            p.begin_render(1.,"5 frames");
            let saved=p.rendering;
            for at in [1.,1.+1./24.] {
                let mut frame=mark(at);
                frame.render=saved;
                frame.after=Arc::new(vec![17;16]);
                p.frames.push(frame);
            }
            p.prune_renders();
            if changed_inputs {
                p.set_binding("example.buffered".into(),"mask".into(),abner_processor_api::SpatialBinding {
                    revision:1,..Default::default()
                });
            }
            p.rate=60.;
            p.begin_render(1.,"5 frames");
            let running=p.rendering;
            p.busy=true;
            p.loop_preview=true;
            p.playback=false;
            let token=p.cancel.clone();
            let generation=p.generation;
            // Match the real worker holding the registry for the whole render.
            let registry=p.registry.clone();
            let _locked=registry.lock().unwrap();
            let row=p.render_row(1,PageViewport::new((1280.,800.), true));
            p.click(row.x+8.,row.y+8.,PageViewport::new((1280.,800.), true));
            assert_eq!(p.current,Some(saved));
            assert_eq!(p.rate,24.,"history restores its rate without waiting for the worker");
            let at=p.take_seek().unwrap();
            p.tick(&info,at,None,&mut uploads,1);
            assert_eq!(p.shown().unwrap().render,saved);
            assert_eq!(uploads.last().unwrap().buf.as_ref(),&vec![17;16]);
            assert!(p.loop_range().is_some());
            // Even overlapping output must not replace the selected render.
            for at in [1.,1.+1./24.] {
                let mut frame=mark(at);
                frame.after=Arc::new(vec![99;16]);
                tx.send(Event::Frame(generation,frame)).unwrap();
            }
            p.tick(&info,at,None,&mut uploads,1);
            assert_eq!(p.current,Some(saved));
            assert_eq!(p.shown().unwrap().after.as_ref(),&vec![17;16]);
            assert!(p.busy && token.check().is_ok());
            // The running row itself can be opened once it has output.
            let row=p.render_row(0,PageViewport::new((1280.,800.), true));
            p.click(row.x+8.,row.y+8.,PageViewport::new((1280.,800.), true));
            let at=p.take_seek().unwrap();
            p.tick(&info,at,None,&mut uploads,1);
            assert_eq!(p.shown().unwrap().render,running);
            p.open_render(saved);
            let at=p.take_seek().unwrap();
            tx.send(Event::Done(generation,Ok(()))).unwrap();
            p.tick(&info,at,None,&mut uploads,1);
            assert_eq!(p.current,Some(saved));
            assert_eq!(p.shown().unwrap().render,saved);
            assert!(p.take_autoplay().is_none(),"completion must not take over review");
        }
    }
    #[test]
    fn a_render_in_flight_survives_changes_and_leaving_the_page() {
        let mut p = Panel::default();
        p.enter();
        p.begin_render(1.0, "frame");
        p.busy = true;
        let (token, generation, id) = (p.cancel.clone(), p.generation, p.rendering);
        // Another chain, then another page: neither stops it.
        p.settings["$probe"] = json!(1);
        p.changed();
        p.close();
        assert!(token.check().is_ok() && p.busy && p.generation == generation);
        p.prune_renders();
        assert_eq!(p.renders.len(), 1, "it stays in the renders pane");
        assert_ne!(p.render_key, p.frames_key);
        // Only a manual cancel (here: the bin) ends it.
        p.delete_render(id);
        assert!(token.check().is_err() && !p.busy && p.generation > generation);
        assert!(p.renders.is_empty());
    }
    #[test]
    fn preview_controls_cancel_without_losing_cached_frames_and_tab_compares() {
        let mut p = populated(registry());
        p.enter();
        p.enabled.fill(true);
        p.time = 1.0;
        p.frames = vec![mark(1.0)];
        assert!(p.key(Key::Tab));
        assert!(!p.show_rendered);
        assert!(p.key(Key::Tab));
        assert!(p.show_rendered);
        assert!(p.seek.is_none(), "A/B does not seek or switch sources");
        let vp = (1280.0, 800.0);
        let viewport = PageViewport::new(vp, true);
        for rendered in [false, true] {
            // The row rests on the shown picture, which the switch changes.
            let single = p.selector_board(viewport).view_buttons(Mode::Overlay)[0].r;
            assert!(p.click(single.x + 5., single.y + 5., viewport));
            assert_eq!(p.show_rendered, rendered);
        }
        assert!(p.seek.is_none() && p.pending_preview.is_none(), "the switch neither seeks nor renders");
        // The progress panel is not there until a preview is asked for: the
        // inspector Preview button brings it up.
        assert_eq!(p.progress_panel(viewport).h, 0.0);
        let before = p.viewer(viewport);
        p.length = 1; // The bar is set to five frames.
        let preview = p.preview_button(viewport);
        p.click(preview.x + 5.0, preview.y + 5.0, viewport);
        assert_eq!(p.pending_preview.take(), Some((5, "5 frames")));
        assert!(p.log.shown);
        assert!(p.viewer(viewport).h < before.h, "the picture gives the panel its room");
        // Closing the pane keeps its log; the next request brings both back.
        p.log_push(LogKind::Info, "kept");
        let close = p.log_close(viewport);
        assert!(p.click(close.x + 5.0, close.y + 5.0, viewport));
        assert!(!p.log.shown && p.progress_panel(viewport).h == 0.0 && p.log.lines.len() == 1);
        p.key(Key::Char('p'));
        assert_eq!(p.pending_preview, Some((5, "5 frames")));
        assert_eq!(p.length, 1);
        assert!(p.pending_preview.is_some() && p.log.shown && p.log.lines[0].text == "kept");
        assert_eq!(p.bar_preview_label(), "Preview");
        p.busy = true;
        assert_eq!(p.bar_preview_label(), "Cancel");
        let token = p.cancel.clone();
        let generation = p.generation;
        p.cancel_preview();
        assert!(token.check().is_err());
        assert!(p.generation > generation, "late output must be rejected");
        assert!(!p.busy && p.pending_preview.is_none() && p.pending.is_none());
        assert_eq!(p.frames.len(), 1, "Cancel preserves completed previews");
        p.time = 2.0;
        p.key(Key::Tab);
        assert!(p.show_rendered, "no cached output must not toggle to an unrelated frame");
    }
    #[test]
    fn total_bar_folds_frame_steps_and_phase_progress_stays_detail() {
        let mut p = populated(Registry::default());
        let feedback = |frame: Option<(u64, u64)>, phase: Option<u64>| StageFeedback {
            name: "Wonder".into(), index: 0, count: 1,
            progress: Progress { phase: "Tiles".into(), completed: 12, total: phase },
            frame: frame.map(|(completed, total)| FrameProgress { phase: "transformer".into(), completed, total, frames: 0 }),
            rates: StageClock::new(Instant::now()).rates,
        };
        p.busy = true;
        p.expected = 1;
        // A finished phase is not a finished frame: the reported bug, a bar at
        // 100% while the frame kept rendering.
        p.feedback = Some(feedback(None, Some(12)));
        assert_eq!(p.render_fraction(), None, "activity, not a percentage");
        assert_eq!(p.preview_progress().unwrap().1, 0.3);
        assert_eq!(p.frame_bar(), Some(1.0), "the phase still shows as detail");
        p.feedback = Some(feedback(Some((21, 63)), Some(12)));
        assert!((p.render_fraction().unwrap() - 1.0 / 3.0).abs() < 1e-6);
        assert_eq!(p.frame_bar(), None, "one frame: the total already is the frame");
        p.feedback = Some(feedback(Some((63, 63)), None));
        assert!(p.render_fraction().unwrap() < 1.0, "the last step is not the delivered frame");
        assert!(p.feedback.as_ref().unwrap().status().ends_with("transformer · step 63/63"));
        assert_eq!(p.preview_progress(), p.render_fraction().map(|width| (0., width)));
        p.busy = false;
        p.render_result = Some(true);
        assert_eq!(p.preview_progress(), None);
        p.busy = true;
        // A stretch: whole frames plus the working one, and a frame bar.
        p.render_floor.set(0.0);
        p.expected = 4;
        p.preview_count = 1;
        p.feedback = Some(feedback(Some((21, 63)), None));
        assert!((p.render_fraction().unwrap() - (1.0 + 1.0 / 3.0) / 4.0).abs() < 1e-6);
        assert!((p.frame_bar().unwrap() - 1.0 / 3.0).abs() < 1e-6);
        // The call returned before its frame landed: the bar holds.
        p.feedback = Some(feedback(None, None));
        assert!((p.render_fraction().unwrap() - (1.0 + 1.0 / 3.0) / 4.0).abs() < 1e-6);
    }
    #[test]
    fn preview_counts_only_requested_outputs_of_a_temporal_batch() {
        let mut p = populated(Registry::default());
        p.busy = true;
        p.feedback = Some(StageFeedback {
            name: "Astra".into(), index: 0, count: 1,
            progress: Progress { phase: "Encoding frames".into(), completed: 0, total: None },
            frame: Some(FrameProgress { phase: "Encoding frames".into(), completed: 1, total: 2, frames: 8 }),
            rates: StageClock::new(Instant::now()).rates,
        });
        for (expected, delivered, fraction) in [(1, 0, 0.5), (16, 0, 0.25), (4, 2, 0.75)] {
            p.expected = expected;
            p.preview_count = delivered;
            p.render_floor.set(0.0);
            assert_eq!(p.render_fraction(), Some(fraction));
        }
    }
    #[test]
    fn frame_reports_end_with_their_call() {
        struct Stepping(Option<abner_processor_api::FrameProgressReporter>);
        impl Session for Stepping {
            fn set_frame_progress_reporter(&mut self, r: abner_processor_api::FrameProgressReporter) { self.0 = Some(r); }
            fn process(&mut self, input: Frame) -> Result<Vec<Frame>, String> {
                (self.0.as_ref().unwrap())(FrameProgress { phase: "step".into(), completed: 2, total: 2, frames: 0 });
                Ok(vec![input])
            }
            fn finish(&mut self) -> Result<Vec<Frame>, String> { Ok(vec![]) }
            fn output_dimensions(&self) -> [usize; 2] { [2, 2] }
            fn cancellation(&self) -> Cancellation { Cancellation::default() }
            fn progress(&self) -> Progress { Progress::default() }
        }
        let live = LiveProgress::default();
        let stage = Arc::new(StageLive { live: Some(live.clone()), generation: 3, name: "S".into(), index: 0, count: 1,
            frames: Arc::default(), state: Mutex::new((StageClock::new(Instant::now()), Progress::default(), None)) });
        let mut inner = Stepping(None);
        let seen = Arc::new(Mutex::new(Vec::new()));
        inner.set_frame_progress_reporter(Arc::new({
            let (stage, seen, live) = (stage.clone(), seen.clone(), live.clone());
            move |f| { stage.frame(Some(f)); seen.lock().unwrap().push(live.lock().unwrap().as_ref().unwrap().1.frame.clone()); }
        }));
        let mut session = ReportingSession { inner: Box::new(inner), report: Arc::new(|_| {}),
            frames: Arc::default(), callbacks: Arc::new(AtomicU64::new(1)),
            call_boundary: Arc::new({ let stage = stage.clone(); move || stage.frame(None) }) };
        session.process(Frame { width: 2, height: 2, pixels: vec![0; 12], pts: 0, duration: 1, time_base: [1, 24] }).unwrap();
        assert_eq!(seen.lock().unwrap()[0].as_ref().unwrap().completed, 2, "live during the call");
        assert!(live.lock().unwrap().as_ref().unwrap().1.frame.is_none(), "cleared when it returns");
    }
    #[test]
    fn stage_feedback_never_invents_a_percentage() {
        let mut progress = Progress {
            phase: "Tiles".into(),
            completed: 1,
            total: None,
        };
        assert_eq!(
            stage_status("Example", &progress),
            "Example · Tiles · working"
        );
        progress.total = Some(0);
        assert!(!stage_status("Example", &progress).contains('%'));
        progress.total = Some(4);
        assert!(stage_status("Example", &progress).ends_with("25% of phase"));
        progress.completed = 9;
        assert!(stage_status("Example", &progress).ends_with("100% of phase"));
        progress.phase.clear();
        assert!(stage_status("Example", &progress).contains("Processing"));
    }
    #[test]
    fn throughput_and_eta_use_measured_work_and_reset_at_phase_boundaries() {
        let start = Instant::now();
        let mut clock = StageClock::new(start);
        let mut p = Progress { phase: "Tiles".into(), completed: 0, total: Some(10) };
        assert!(clock.sample(&p, 0, start).eta(&p, start).is_none());
        p.completed = 2;
        let now = start + Duration::from_secs(2);
        let rate = clock.sample(&p, 0, now);
        assert_eq!(rate.eta(&p, now), Some(8.0));
        assert!(rate.output_fps(now).is_none(), "tiles are not output frames");
        p.completed = 4;
        let now = start + Duration::from_secs(4);
        let rate = clock.sample(&p, 1, now);
        assert_eq!(rate.output_fps(now), Some(0.25));
        assert_eq!(rate.eta(&p, now), Some(6.0));
        // A batch restarting the same phase must not inherit the previous rate.
        p.completed = 0;
        let now = start + Duration::from_secs(5);
        assert!(clock.sample(&p, 1, now).eta(&p, now).is_none());
        p.completed = 1;
        let now = start + Duration::from_secs(6);
        assert_eq!(clock.sample(&p, 1, now).eta(&p, now), Some(9.0));
        p.phase = "Opaque device call".into();
        p.total = None;
        assert!(clock.sample(&p, 1, now).eta(&p, now).is_none());
        p.phase = "Next pass".into();
        p.total = Some(100);
        p.completed = 50;
        assert!(clock.sample(&p, 1, now).eta(&p, now).is_none(), "first observed count has no measured rate");
        p.completed = 100;
        assert_eq!(clock.sample(&p, 2, now).eta(&p, now), Some(0.0));
    }
    #[test]
    fn detailed_callbacks_are_not_overwritten_by_frame_counter_fallbacks() {
        struct Detailed(abner_processor_api::ProgressReporter);
        impl Session for Detailed {
            fn process(&mut self, input: Frame) -> Result<Vec<Frame>, String> {
                (self.0)(Progress { phase: "Continuous preview".into(), completed: 45, total: Some(100) });
                Ok(vec![input])
            }
            fn finish(&mut self) -> Result<Vec<Frame>, String> { Ok(vec![]) }
            fn output_dimensions(&self) -> [usize; 2] { [2, 2] }
            fn cancellation(&self) -> Cancellation { Cancellation::default() }
            fn progress(&self) -> Progress { Progress { phase: "legacy frame count".into(), completed: 1, total: None } }
        }
        let events = Arc::new(Mutex::new(Vec::new()));
        let captured = events.clone();
        let report: abner_processor_api::ProgressReporter = Arc::new(move |p| captured.lock().unwrap().push(p));
        let callbacks = Arc::new(AtomicU64::new(0));
        let observed = callbacks.clone();
        let detailed = report.clone();
        let frames = Arc::new(AtomicU64::new(0));
        let mut session = ReportingSession {
            inner: Box::new(Detailed(Arc::new(move |p| { observed.fetch_add(1, Ordering::Relaxed); detailed(p); }))),
            report, callbacks, frames: frames.clone(), call_boundary: Arc::new(|| {}),
        };
        session.process(Frame { width: 2, height: 2, pixels: vec![0; 12], pts: 0, duration: 1, time_base: [1, 24] }).unwrap();
        let events = events.lock().unwrap();
        assert_eq!(events.last().unwrap().phase, "Continuous preview");
        assert_eq!(events.last().unwrap().completed, 45);
        assert!(!events.iter().any(|p| p.phase == "legacy frame count"));
        assert_eq!(frames.load(Ordering::Relaxed), 1);
    }
    #[test]
    fn whole_clip_capability_is_visible_but_not_previewable() {
        struct WholeClip;
        impl abner_processor_api::Factory for WholeClip {
            fn descriptor(&self) -> Descriptor {
                BufferedFactory.descriptor()
            }
            fn capabilities(&self) -> Capabilities {
                Capabilities {
                    role: Role::PostProcessor,
                    input: InputRequirement::WholeClip,
                }
            }
            fn create(&self, _: usize, _: usize, _: &Value) -> Result<Box<dyn Session>, String> {
                panic!("whole-clip processor must not be opened as a frame processor")
            }
        }
        let mut registry = Registry::default();
        registry.register(Box::new(WholeClip)).unwrap();
        let p = populated(registry);
        assert!(!p.supported[0]);
        assert_eq!(
            capability_label(p.capabilities[0]),
            "Post-processor · needs entire clip"
        );
    }
    #[test]
    fn rail_cards_select_switch_and_fold_like_sources() {
        struct Tagged(&'static str, Vec<Category>);
        impl abner_processor_api::Factory for Tagged {
            fn categories(&self) -> Vec<Category> {
                self.1.clone()
            }
            fn descriptor(&self) -> Descriptor {
                Descriptor { id: self.0.into(), ..BufferedFactory.descriptor() }
            }
            fn create(&self, w: usize, h: usize, s: &Value) -> Result<Box<dyn Session>, String> {
                BufferedFactory.create(w, h, s)
            }
        }
        let mut r = Registry::default();
        r.register(Box::new(Tagged("example.a", vec![Category::Upscaling, Category::Denoising, Category::Upscaling]))).unwrap();
        r.register(Box::new(Tagged("example.b", vec![]))).unwrap();
        let mut p = populated(r);
        p.enter();
        // Sorted, deduplicated, and labelled; none declared reads as such.
        assert_eq!(category_label(&p.categories[0]), "Upscaling · Denoising");
        assert_eq!(category_label(&p.categories[1]), "Uncategorized");
        let vp = (1280.0, 900.0);
        let viewport = PageViewport::new(vp, true);
        let card = p.card(1, viewport);
        assert!(p.click(card.x + 60.0, card.y + 20.0, viewport));
        assert_eq!(p.selected, 1);
        assert_eq!(p.enabled, [false, false], "a card click focuses, never enables");
        let check = Panel::card_switch(p.card(0, viewport));
        p.click(check.x + 5.0, check.y + 5.0, viewport);
        assert_eq!(p.enabled, [true, false]);
        assert_eq!(p.selected, 1, "the enable switch doesn't move focus");
        let (grip, inspector) = p.detail(viewport.size);
        assert!(inspector.h > 0.0);
        p.click(grip.x + 20.0, grip.y + 5.0, viewport);
        assert!(p.animating());
        p.move_selected(-1);
        assert_eq!(category_label(&p.categories[0]), "Uncategorized");
        assert_eq!(p.enabled, [false, true], "flags travel with their processor");
    }
    #[test]
    fn category_chips_filter_the_rows_and_keep_focus_visible() {
        struct Tagged(&'static str, Vec<Category>);
        impl abner_processor_api::Factory for Tagged {
            fn categories(&self) -> Vec<Category> {
                self.1.clone()
            }
            fn descriptor(&self) -> Descriptor {
                Descriptor { id: self.0.into(), ..BufferedFactory.descriptor() }
            }
            fn create(&self, w: usize, h: usize, s: &Value) -> Result<Box<dyn Session>, String> {
                BufferedFactory.create(w, h, s)
            }
        }
        let mut r = Registry::default();
        r.register(Box::new(Tagged("example.a", vec![Category::Denoising]))).unwrap();
        r.register(Box::new(Tagged("example.b", vec![Category::Interpolation]))).unwrap();
        r.register(Box::new(Tagged("example.c", vec![Category::Denoising]))).unwrap();
        let mut p = Panel::new(r);
        p.open_picker();
        let vp = (1280.0, 800.0);
        let viewport = PageViewport::new(vp, true);
        let chips = p.picker_chips(vp);
        assert_eq!(chips.iter().map(|(_,_,l,_)|l.as_str()).collect::<Vec<_>>(), ["ALL", "STARRED", "INTERPOLATION", "DENOISING"]);
        assert_eq!(chips.iter().map(|chip| chip.3.as_str()).collect::<Vec<_>>(), ["3", "0", "1", "2"]);
        p.starred.insert(p.descriptors[1].id.clone());
        p.picker.as_mut().unwrap().search = "example.b".into();
        assert_eq!(p.picker_chips(vp).iter().map(|chip| chip.3.as_str()).collect::<Vec<_>>(), ["1", "1", "1", "0"]);
        p.picker.as_mut().unwrap().search.clear();
        p.pick_candidate(1);
        let (chip, ..) = chips[3];
        p.click(chip.x + chip.w / 2.0, chip.y + chip.h / 2.0, viewport);
        assert_eq!(p.filter, picker::CatalogFilter::Category(Category::Denoising));
        assert_eq!(p.catalog_visible(), [0,2]);
        assert_eq!(p.selected, 0);
        assert!(p.visible().is_empty(), "filtering the catalog never populates the chain");
        let second = p.catalog_row(1, p.picker_layout(vp).list);
        p.click(second.x+20.0,second.y+10.0,viewport);
        assert_eq!(p.selected, 2);
        let (all, ..)=p.picker_chips(vp)[0];
        p.click(all.x+5.0,all.y+5.0,viewport);
        assert_eq!(p.catalog_visible(), [1,0,2]);
        p.cancel_picker();
        assert_eq!(p.selected,0);
    }

    #[test]
    fn processor_drag_commits_on_drop_and_preserves_stage_state() {
        let mut registry = Registry::default();
        registry.register(Box::new(BufferedFactory)).unwrap();
        registry.register(Box::new(ScalingFactory)).unwrap();
        let mut p = populated(registry);
        p.enter();
        p.toggle_enabled(0);
        p.toggle_enabled(1);
        p.select(0);
        p.settings["strength"] = json!(0.75);
        p.changed();
        let original = p.export_setup().1;
        let vp = (1280.0, 900.0);
        let viewport = PageViewport::new(vp, true);
        let first = p.card(0, viewport);
        let last = p.card(1, viewport);
        let x = first.x + 20.0;
        let y = first.y + 10.0;
        // Click jitter must not reorder, and the switch is never a drag handle.
        p.click(x, y, viewport);
        p.pointer(x + 1.0, y + 1.0, viewport);
        p.release();
        assert_eq!(p.export_setup().1, original);
        let switch = Panel::card_switch(p.card(0, viewport));
        p.click(switch.x + 2.0, switch.y + 2.0, viewport);
        assert!(p.card_drag.is_none());
        p.toggle_enabled(0);
        // Crossing a row previews insertion; only release changes the chain.
        p.click(x, y, viewport);
        p.pointer(x, last.y + last.h - 1.0, viewport);
        assert_eq!(p.export_setup().1, original);
        assert!(matches!(p.card_drag, Some(CardDrag { active: true, target: Some(1), .. })));
        p.release();
        assert_eq!(p.selected, 1);
        assert_eq!(p.settings["strength"], json!(0.75));
        assert_eq!(p.export_setup().1, vec![original[1].clone(), original[0].clone()]);
        assert_eq!(p.chain(), p.export_setup().1);
        assert_eq!(p.scales[0][0].factor, 2);
        // Escape and dropping outside the list both cancel the proposed move.
        for escape in [false, true] {
            p.card_slides.clear(); // This gesture starts after the preceding drop has settled.
            let c = p.card(1, viewport);
            p.click(x, c.y + 10.0, viewport);
            p.pointer(x, first.y + 1.0, viewport);
            if escape { assert!(p.key(Key::Escape)); }
            else { p.pointer(vp.0 / 2.0, first.y, viewport); }
            p.release();
            assert_eq!(p.selected, 1);
        }
        p.card_slides.clear();
        p.click(x, last.y + 10.0, viewport);
        p.pointer(x, first.y + 1.0, viewport);
        p.release();
        assert_eq!(p.export_setup().1, original);
    }
    #[test]
    fn switch_click_targets_the_card_drawn_on_top_during_a_slide() {
        let mut registry = Registry::default();
        registry.register(Box::new(BufferedFactory)).unwrap();
        registry.register(Box::new(ScalingFactory)).unwrap();
        let mut p = populated(registry);
        p.enter();
        let viewport = PageViewport::new((1280., 900.), true);
        let offset = (0., -CARD_PITCH);
        p.card_slides.insert(p.descriptors[1].id.clone(), CardSlide {
            from: offset, to: offset, at: Instant::now(),
        });
        let switch = Panel::card_switch(p.card(0, viewport));
        let before = p.enabled.clone();
        p.click(switch.x + 4., switch.y + 4., viewport);
        assert_eq!(p.enabled[0], before[0]);
        assert_ne!(p.enabled[1], before[1]);
    }

    #[test]
    fn processor_drag_rows_animate_and_settle_without_jumps() {
        let mut registry = Registry::default();
        registry.register(Box::new(BufferedFactory)).unwrap();
        registry.register(Box::new(ScalingFactory)).unwrap();
        let mut p = populated(registry);
        p.enter();
        let vp = (1280.0, 900.0);
        let viewport = PageViewport::new(vp, true);
        let first = p.card(0, viewport);
        let second = p.card(1, viewport);
        p.click(first.x + 20.0, first.y + 10.0, viewport);
        p.pointer(first.x + 35.0, second.y + second.h - 1.0, viewport);
        let lifted = p.animated_card(0, viewport, Instant::now());
        assert_eq!(lifted.x, first.x + 15.0);
        assert_eq!(lifted.y, second.y + second.h - 11.0);
        let mut items = Vec::new();
        p.draw(&mut items, viewport, 0, (1.0, (0.5, 0.5)), true, &crate::config::Config::default().compare, |items, video| video.draw(items, true));
        let label = items.iter().rev().find_map(|item| match item {
            Item::Text(t) if t.text == p.descriptors[0].name => Some(t),
            _ => None,
        }).unwrap();
        assert_eq!((label.x, label.y), (lifted.x + 31.0, lifted.y + lifted.h / 2.0));
        assert!(matches!(items.iter().rev().find(|item| matches!(item, Item::Clip(_))),
            Some(Item::Clip(None))), "the floating card is painted above the clipped panels");
        let displaced_id = p.descriptors[1].id.clone();
        let slide = p.card_slides[&displaced_id];
        assert_eq!(slide.offset(slide.at), (0.0, 0.0));
        let middle = slide.offset(slide.at + Duration::from_secs_f32(CARD_SLIDE_S / 2.0));
        assert!(middle.1 < 0.0 && middle.1 > -CARD_PITCH);
        assert_eq!(slide.offset(slide.at + Duration::from_secs(1)), (0.0, -CARD_PITCH));
        assert!(p.animating());
        // Reversing the insertion starts exactly at the current interpolated position.
        let now = Instant::now();
        let before = p.card_offset(1, now);
        p.card_drag.as_mut().unwrap().target = Some(0);
        p.animate_card_gap(now);
        assert_eq!(p.card_slides[&displaced_id].from, before);
        assert_eq!(p.card_slides[&displaced_id].to, (0.0, 0.0));
        p.pointer(first.x + 35.0, second.y + second.h - 1.0, viewport);
        let lifted = p.animated_card(0, viewport, Instant::now());
        p.release();
        assert_eq!(p.selected, 1);
        let landing = p.card_slides[&p.descriptors[1].id];
        let start = p.animated_card(1, viewport, landing.at);
        assert_eq!((start.x, start.y), (lifted.x, lifted.y));
        assert!(p.floating_card(), "the settling row stays above the rail clip");
        let end = p.animated_card(1, viewport, landing.at + Duration::from_secs(1));
        assert_eq!((end.x, end.y), (second.x, second.y));
        // Once transitions end the page can idle again.
        for slide in p.card_slides.values_mut() { slide.at -= Duration::from_secs(1); }
        assert!(!p.animating() && !p.floating_card());
        p.click(second.x + 20.0, second.y + 10.0, viewport);
        p.pointer(first.x + 40.0, first.y + 1.0, viewport);
        let lifted = p.animated_card(1, viewport, Instant::now());
        p.key(Key::Escape);
        let returning = p.card_slides[&p.descriptors[1].id];
        let start = p.animated_card(1, viewport, returning.at);
        assert_eq!((start.x, start.y), (lifted.x, lifted.y));
        assert_eq!(p.selected, 1, "cancel preserves the model order");
    }
    #[test]
    fn paired_spatial_controls_stay_separate_and_leave_room_for_settings() {
        let mut p=Panel::default();
        p.fields=vec![
            Field{key:"mask".into(),title:"Removal (Mask)".into(),kind:Kind::Spatial{key:"mask".into(),crop:false},default:None,required:true,description:None},
            Field{key:"region".into(),title:"Search Area (Crop)".into(),kind:Kind::Spatial{key:"region".into(),crop:true},default:None,required:false,description:None},
            Field{key:"strength".into(),title:"Strength".into(),kind:Kind::Bool,default:None,required:false,description:None},
        ];
        p.added=vec![true];
        for width in [720.,900.,1280.] {
            let vp=(width,800.);let a=p.row(0,vp);let b=p.row(1,vp);let next=p.row(2,vp);
            // The mask leads at full width: tile, then Paint mask | Autodetect.
            let tile=mask_tile(a);let [paint,detect]=mask_buttons(a);
            assert_eq!(tile.w,p.right(vp)-40.);
            assert!(tile.y+tile.h<paint.y && paint.x+paint.w<detect.x);
            assert!(detect.x+detect.w<=width-20.+0.01);
            assert!(paint.y+paint.h<=a.y+a.h && a.y+a.h<b.y,"the crop tile starts below the mask's buttons");
            let crop=spatial_button(b);
            assert!(crop.y+crop.h<next.y);
            assert_eq!(next.w,p.right(vp)-40.);
        }
        assert_eq!(p.settings_rows(),3);
        assert_eq!(p.mask_count(),1);
    }
    #[test]
    fn spatial_thumbnails_show_mask_coverage_and_region_bounds() {
        let r = RectPx { x:10.,y:20.,w:64.,h:36. };
        let mut items = Vec::new();
        let mut pixels = vec![0;128*72]; pixels[30*128+40]=255;
        draw_mask_preview(&mut items,r,[128,72],&pixels);
        assert_eq!(items.len(),1,"even a small mask must remain visible in the thumbnail");
        let Item::Rect(cell) = &items[0] else {panic!("mask cell")};
        assert!(cell.r.x>=r.x && cell.r.x+cell.r.w<=r.x+r.w);
        items.clear();
        draw_region_preview(&mut items,r,[128,72],[32,18,64,36]);
        let Some(Item::Rect(outline)) = items.last() else {panic!("region outline")};
        assert_eq!(outline.r.x,26.); assert_eq!(outline.r.y,29.);
        assert_eq!(outline.r.w,32.); assert_eq!(outline.r.h,18.);
    }
    #[test]
    fn model_locations_are_hidden_and_masks_remain_manual() {
        let mut p = Panel::default();
        p.descriptors = vec![abner_processor_api::Factory::descriptor(&BufferedFactory)];
        p.descriptors[0].settings_schema["properties"]["model"] = json!({"type":"string","format":"file-path","default":"automatic"});
        p.saved = vec![defaults(&fields(&p.descriptors[0].settings_schema))];
        p.enabled = vec![false];
        p.added = vec![true];
        p.supported = vec![true];
        p.declarations.insert("example.buffered".into(),vec![abner_processor_api::SpatialInputDescriptor {
            key:"mask".into(),title:"Removal mask".into(),kind:abner_processor_api::SpatialInputKind::Mask,required:true,
        }]);
        p.select(0);
        assert!(matches!(p.fields[0].kind,Kind::Spatial{crop:false,..}));
        assert!(!p.fields.iter().any(|f| f.key=="model"));
        assert_eq!(p.settings["model"],"automatic");
        assert_eq!(p.missing_mask(0),Some("mask"));
        p.open_picker();
        assert!(!p.fields.iter().any(|f|matches!(f.kind,Kind::Spatial{..})));
        p.cancel_picker();
        assert!(matches!(p.fields[0].kind,Kind::Spatial{crop:false,..}));
        assert!(p.editor_request.is_none());
        p.open = true;
        let row = p.row(0,(1280.,800.));
        p.click(row.x+10.,row.y+35.,PageViewport::new((1280.,800.), true));
        assert_eq!(p.editor_request.take(),Some(("example.buffered".into(),"mask".into(),false)));
        assert!(!p.editor_autodetect,"the tile paints");
        // The two buttons under the tile, and their keys: Paint mask (M)
        // opens the editor, Autodetect (D) opens it with its panel up.
        let [paint,detect]=mask_buttons(row);
        p.click(paint.x+5.,paint.y+5.,PageViewport::new((1280.,800.), true));
        assert!(p.editor_request.take().is_some() && !p.editor_autodetect);
        p.click(detect.x+5.,detect.y+5.,PageViewport::new((1280.,800.), true));
        assert!(p.editor_request.take().is_some() && std::mem::take(&mut p.editor_autodetect));
        assert!(p.request_mask(true));
        assert_eq!(p.editor_request.take(),Some(("example.buffered".into(),"mask".into(),false)));
        assert!(std::mem::take(&mut p.editor_autodetect));
        p.editing=Some((0,String::new()));
        assert!(!p.request_mask(false),"typing in a field keeps its keys");
        p.editing=None;
        p.set_binding("example.buffered".into(),"mask".into(),abner_processor_api::SpatialBinding {mask:Some(Arc::new(vec![255])),..Default::default()});
        assert!(p.missing_mask(0).is_none());
        p.select(0);
        assert!(p.editor_request.is_none());
    }
    struct BufferedFactory;
    impl abner_processor_api::Factory for BufferedFactory {
        fn descriptor(&self) -> Descriptor {
            Descriptor {
                id: "example.buffered".into(),
                name: "Buffered example".into(),
                settings_schema: json!({"properties":{"strength":{"type":"number","minimum":0.0,"maximum":1.0,"default":0.5},"mode":{"type":"string","enum":["a","b"],"default":"a"},"path":{"type":"string"}}}),
                presets: vec![],
            }
        }
        fn create(
            &self,
            w: usize,
            h: usize,
            _: &Value,
        ) -> Result<Box<dyn abner_processor_api::Session>, String> {
            Ok(Box::new(Buffered {
                pending: None,
                dimensions: [w, h],
                next: None,
                cancel: Cancellation::default(),
            }))
        }
    }
    struct Buffered {
        pending: Option<Frame>,
        dimensions: [usize; 2],
        next: Option<i64>,
        cancel: Cancellation,
    }
    impl abner_processor_api::Session for Buffered {
        fn process(&mut self, f: Frame) -> Result<Vec<Frame>, String> {
            self.cancel.check()?;
            if self.next.is_some_and(|pts| f.pts != pts) {
                return Err("discontinuous time".into());
            }
            self.next = Some(f.pts + f.duration);
            Ok(self.pending.replace(f).into_iter().collect())
        }
        fn finish(&mut self) -> Result<Vec<Frame>, String> {
            Ok(self.pending.take().into_iter().collect())
        }
        fn output_dimensions(&self) -> [usize; 2] {
            self.dimensions
        }
        fn cancellation(&self) -> Cancellation {
            self.cancel.clone()
        }
        fn progress(&self) -> abner_processor_api::Progress {
            abner_processor_api::Progress {
                phase: "example".into(),
                completed: 0,
                total: None,
            }
        }
    }
    /// Nearest-neighbour upscaler declaring a 2x model (`{"scale": 2}`),
    /// the fixture for the Downsize input row.
    struct ScalingFactory;
    impl abner_processor_api::Factory for ScalingFactory {
        fn descriptor(&self) -> Descriptor {
            Descriptor {
                id: "example.scaling".into(),
                name: "Scaling example".into(),
                settings_schema: json!({"properties":{"scale":{"type":"integer","minimum":1,"maximum":4,"default":1}}}),
                presets: vec![],
            }
        }
        fn scales(&self) -> Vec<ScaleOption> {
            vec![ScaleOption { factor: 2, settings: json!({"scale": 2}) }]
        }
        fn create(&self, w: usize, h: usize, s: &Value) -> Result<Box<dyn abner_processor_api::Session>, String> {
            if s.as_object().is_some_and(|map| map.keys().any(|key| key != "scale")) {
                return Err("unexpected scaling processor setting".into());
            }
            let factor = s["scale"].as_u64().unwrap_or(1) as usize;
            Ok(Box::new(Scaling { input: [w, h], factor, cancel: Cancellation::default() }))
        }
    }
    struct Scaling {
        input: [usize; 2],
        factor: usize,
        cancel: Cancellation,
    }
    impl abner_processor_api::Session for Scaling {
        fn process(&mut self, f: Frame) -> Result<Vec<Frame>, String> {
            if [f.width, f.height] != self.input {
                return Err(format!("fed {}x{}, created for {}x{}", f.width, f.height, self.input[0], self.input[1]));
            }
            let (w, h, k) = (f.width, f.height, self.factor);
            let mut pixels = Vec::with_capacity(w * h * k * k * 3);
            for y in 0..h * k {
                for x in 0..w * k {
                    let i = ((y / k) * w + x / k) * 3;
                    pixels.extend_from_slice(&f.pixels[i..i + 3]);
                }
            }
            Ok(vec![Frame { width: w * k, height: h * k, pixels, ..f }])
        }
        fn finish(&mut self) -> Result<Vec<Frame>, String> {
            Ok(vec![])
        }
        fn output_dimensions(&self) -> [usize; 2] {
            [self.input[0] * self.factor, self.input[1] * self.factor]
        }
        fn cancellation(&self) -> Cancellation {
            self.cancel.clone()
        }
        fn progress(&self) -> abner_processor_api::Progress {
            abner_processor_api::Progress { phase: "example".into(), completed: 0, total: None }
        }
    }
    fn registry() -> Registry {
        let mut r = Registry::default();
        r.register(Box::new(BufferedFactory)).unwrap();
        r.register(Box::new(ScalingFactory)).unwrap();
        r
    }
    #[test]
    fn a_plugin_library_reload_updates_the_catalog_in_place() {
        use abner_processor_api::Factory;
        let mut r = Registry::default();
        r.register(Box::new(BufferedFactory)).unwrap();
        let mut p = Panel::new(r);
        p.added[0] = true;
        p.enabled[0] = true;
        let id = p.descriptors[0].id.clone();
        p.saved[0] = json!({"kept": true});
        // A library arrives with a second processor and a new version of the first.
        {
            let mut r = p.registry.lock().unwrap();
            r.register(Box::new(ScalingFactory)).unwrap();
            assert!(r.replace(Box::new(BufferedFactory)).unwrap().is_some());
        }
        p.sync_catalog();
        assert_eq!(p.descriptors.len(), 2);
        assert_eq!(p.descriptors[0].id, id, "a listed processor keeps its place");
        assert!(p.added[0] && p.enabled[0] && p.saved[0]["kept"] == true);
        assert_eq!(p.descriptors[1].id, ScalingFactory.descriptor().id);
        assert!(!p.added[1] && !p.enabled[1], "a new processor joins outside the chain");
        assert_eq!(p.scales[1].len(), ScalingFactory.scales().len());
        assert_eq!([p.saved.len(), p.switch_slides.len(), p.supported.len(), p.capabilities.len(), p.categories.len()], [2; 5]);
    }
    #[test]
    fn preview_caps_only_declared_expensive_options_on_the_render_copy() {
        let schema = json!({"properties":{"reach":{"x-preview-maximum":12},"other":{"maximum":40}}});
        for reach in [4, 12, 240] {
            let export = json!({"reach":reach,"other":40});
            let mut preview = export.clone();
            limit_preview_settings(&mut preview, &schema);
            assert_eq!(preview, json!({"reach":reach.min(12),"other":40}));
            assert_eq!(export["reach"], reach);
        }
    }

    #[test]
    fn export_honors_downsize_settings_for_strict_processors() {
        let fixture = crate::native_decode_tests::Fixture::new();
        let info = crate::probe::probe(&fixture.path).unwrap();
        let registry = registry();
        let period = 1001. / 24000.;
        for (name, settings, scale) in [
            ("off", json!({DOWNSIZE_KEY: 1, "scale": 2}), 2),
            ("half", json!({DOWNSIZE_KEY: 2, "scale": 1}), 1),
        ] {
            let dest = fixture.dir.join(format!("downsize-{name}.mov"));
            let chain = vec![("example.scaling".into(), settings)];
            let mut frames = 0;
            crate::media_io::pipeline_export(
                &info, &dest, &[(0., 12. * period)], &registry, &chain, true,
                None, &Cancellation::default(), &Mutex::default(),
                |_| { frames += 1; Ok(()) },
            ).unwrap();
            let exported = crate::probe::probe(&dest).unwrap();
            assert_eq!(frames, 12, "{name}");
            assert_eq!([exported.width, exported.height], [info.width * scale, info.height * scale], "{name}");
        }
    }

    #[test]
    fn downsize_row_appears_only_for_declared_scales_and_stays_out_of_plugin_settings() {
        let mut panel = populated(registry());
        panel.open = true;
        let scaling = panel.descriptors.iter().position(|d| d.id == "example.scaling").unwrap();
        let buffered = panel.descriptors.iter().position(|d| d.id == "example.buffered").unwrap();
        panel.select(buffered);
        assert!(panel.fields.iter().all(|f| f.key != DOWNSIZE_KEY), "no scales, no row");
        panel.select(scaling);
        let row = panel.fields.iter().position(|f| f.key == DOWNSIZE_KEY).expect("Downsize input row");
        assert_eq!(row, 0, "the host's row leads the plugin's settings");
        assert!(matches!(&panel.fields[row].kind, Kind::Enum(c) if c.len() == 2), "Off and 1/2 only: no 4x model declared");
        assert_eq!(panel.settings[DOWNSIZE_KEY], json!(1));
        let vp = (1280.0, 900.0);
        let r = panel.row(row, vp);
        assert!(panel.click(r.x + r.w / 2.0, r.y + 25.0, PageViewport::new(vp, true)));
        assert_eq!(panel.settings[DOWNSIZE_KEY], json!(1));
        panel.key(Key::Down);
        panel.key(Key::Enter);
        assert_eq!(panel.settings[DOWNSIZE_KEY], json!(2));
        panel.enabled[scaling] = true;
        let chain = panel.chain();
        let stage = chain.iter().find(|(id, _)| id == "example.scaling").unwrap();
        assert_eq!(stage.1[DOWNSIZE_KEY], json!(2), "the chain carries the host key");
        let (plain, factor) = split_downsize(&stage.1);
        assert_eq!(factor, 2);
        assert!(plain.get(DOWNSIZE_KEY).is_none(), "the plugin never sees it");
    }
    #[test]
    fn gui_controls_edit_runtime_settings_without_cancelling() {
        let mut panel = populated(registry());
        panel.open = true;
        let vp = (1280.0, 900.0);
        let viewport = PageViewport::new(vp, true);
        let i = panel
            .fields
            .iter()
            .position(|f| f.key == "strength")
            .unwrap();
        let row = panel.row(i, vp);
        let old = panel.cancel.clone();
        let (start, width) = slider_span(row);
        assert!(panel.click(start + width * 0.75, row.y + 25.0, viewport));
        assert_eq!(panel.settings["strength"], json!(0.75));
        assert!(old.check().is_ok(), "a setting change leaves a render in flight alone");
        assert!(panel.pointer(row.x + row.w, row.y + 25.0, viewport));
        assert_eq!(panel.settings["strength"], json!(1.0));
        assert!(panel.release());
        // The compact value chip edits without starting a track drag.
        let value=slider_value(row);
        assert!(panel.text_field_at(vp, value.x + value.w / 2., value.y + 10.));
        assert!(!panel.text_field_at(vp, start + width / 2., row.y + 25.));
        panel.click(value.x+value.w/2.,value.y+10.,viewport);
        assert!(panel.editing.is_some() && panel.dragging.is_none());
        panel.edit_text(crate::text_edit::Edit::SelectAll);panel.text_input("0.25");panel.key(Key::Enter);
        assert_eq!(panel.settings["strength"],json!(0.25));
        assert_eq!(row.h,36.);
        assert_eq!(panel.settings_height((1280.,800.)),145.);
        let i = panel.fields.iter().position(|f| f.key == "mode").unwrap();
        let row = panel.row(i, vp);
        panel.click(row.x + 20.0, row.y + 25.0, viewport);
        let menu = panel.dropdown_bounds(vp).unwrap();
        panel.click(menu.x + 16.0, menu.y + 44.0, viewport);
        assert_eq!(panel.settings["mode"], json!("b"));
        let i = panel.fields.iter().position(|f| f.key == "path").unwrap();
        let row = panel.row(i, vp);
        assert!(panel.text_field_at(vp, row.x + 20., row.y + 25.));
        panel.click(row.x + 20.0, row.y + 25.0, viewport);
        assert!(panel.text_input("/tmp/example"));
        panel.key(Key::Enter);
        assert_eq!(panel.settings["path"], json!("/tmp/example"));
        panel.click(row.x + 20.0, row.y + 25.0, viewport);
        panel.text_input("/child");panel.key(Key::Enter);
        assert_eq!(panel.settings["path"], json!("/tmp/example/child"));
        panel.click(row.x + 20.0, row.y + 25.0, viewport);
        panel.edit_text(crate::text_edit::Edit::SelectAll);panel.text_input("replacement");panel.key(Key::Enter);
        assert_eq!(panel.settings["path"], json!("replacement"));
        panel.close();
        assert!(panel.cancel.check().is_ok(), "leaving the page keeps the render");
    }
    #[test]
    fn native_preview_preserves_yuv_and_low_rgb16_bits_through_buffered_sessions() {
        use crate::native_decode_tests::{Fixture,Observe,reference};
        let fixture=Fixture::new();let info=crate::probe::probe(&fixture.path).unwrap();
        for format in [PixelFormat::Yuv422p10,PixelFormat::Rgb16] {
            let frames=Arc::new(Mutex::new(Vec::new()));let mut registry=Registry::default();
            registry.register(Box::new(Observe{format,frames:frames.clone()})).unwrap();
            let request=Request {inputs:Default::default(),generation:1,chain:vec![("fixture.observe".into(),json!({}))],target:None,info:info.clone(),start:0.,end:None,cancel:Cancellation::default(),budget:DEFAULT_PREVIEW_BYTES};
            let (tx,rx)=mpsc::sync_channel(FRAMES+2);render(&registry,&request,&tx,None,None).unwrap();
            let mut displayed=0;while let Ok(Event::Frame(_,f))=rx.try_recv(){assert!(!f.changed);displayed+=1;}assert_eq!(displayed,12);
            let frames=frames.lock().unwrap();assert_eq!(frames.len(),12);
            for (i,f) in frames.iter().enumerate() {
                let expected=abner_processing::color::convert(reference(&fixture.path,i as u64),format).unwrap();
                match (&f.pixels,expected.pixels) {
                    (FramePixels::Yuv16(a),FramePixels::Yuv16(b))=>{assert_eq!(a,&b);assert!(a[0].iter().any(|v|v%4!=0));},
                    (FramePixels::Rgb16(a),FramePixels::Rgb16(b))=>{assert_eq!(a,&b);assert!(a.iter().any(|v|v%257!=0));},
                    _=>panic!("negotiated storage changed"),
                }
            }
        }
    }

    /// The shared registry is locked to set a job up, not while it runs: an
    /// export must not keep a preview render waiting, nor the other way round.
    #[test]
    fn jobs_release_the_registry_while_frames_are_processed() {
        type Slot = Arc<std::sync::OnceLock<std::sync::Weak<Mutex<Registry>>>>;
        type Seen = Arc<Mutex<Vec<bool>>>;
        struct ProbeFactory(Slot, Seen);
        struct ProbeSession(Box<dyn Session>, Slot, Seen);
        impl abner_processor_api::Factory for ProbeFactory {
            fn descriptor(&self) -> Descriptor { BufferedFactory.descriptor() }
            fn create(&self, w: usize, h: usize, settings: &Value) -> Result<Box<dyn Session>, String> {
                Ok(Box::new(ProbeSession(BufferedFactory.create(w, h, settings)?, self.0.clone(), self.1.clone())))
            }
        }
        impl Session for ProbeSession {
            fn process(&mut self, frame: Frame) -> Result<Vec<Frame>, String> {
                let registry = self.1.get().unwrap().upgrade().unwrap();
                self.2.lock().unwrap().push(registry.try_lock().is_ok());
                self.0.process(frame)
            }
            fn finish(&mut self) -> Result<Vec<Frame>, String> { self.0.finish() }
            fn output_dimensions(&self) -> [usize; 2] { self.0.output_dimensions() }
            fn cancellation(&self) -> Cancellation { self.0.cancellation() }
            fn progress(&self) -> Progress { self.0.progress() }
        }
        let (slot, seen) = (Slot::default(), Seen::default());
        let mut registry = Registry::default();
        registry.register(Box::new(ProbeFactory(slot.clone(), seen.clone()))).unwrap();
        let registry = Arc::new(Mutex::new(registry));
        slot.set(Arc::downgrade(&registry)).unwrap();
        let fixture = crate::native_decode_tests::Fixture::new();
        let info = crate::probe::probe(&fixture.path).unwrap();
        let chain = vec![("example.buffered".to_string(), json!({}))];
        let request = Request {
            inputs: Default::default(),
            generation: 1, chain: chain.clone(), target: None,
            info: info.clone(), start: 0.0, end: None, cancel: Cancellation::default(),
            budget: DEFAULT_PREVIEW_BYTES,
        };
        let (tx, _rx) = mpsc::sync_channel(64);
        render(&*registry, &request, &tx, None, None).unwrap();
        let preview = std::mem::take(&mut *seen.lock().unwrap());
        assert!(!preview.is_empty() && preview.iter().all(|free| *free), "{preview:?}");
        crate::media_io::pipeline_export(
            &info, &fixture.dir.join("unlocked.mov"), &[(0., 12. * 1001. / 24000.)], &*registry, &chain,
            true, None, &Cancellation::default(), &Mutex::default(), |_| Ok(()),
        ).unwrap();
        let export = std::mem::take(&mut *seen.lock().unwrap());
        assert!(!export.is_empty() && export.iter().all(|free| *free), "{export:?}");
    }

    /// `cargo test --release --lib preview_throughput -- --ignored --nocapture`:
    /// a 4K segment render through a one-frame-delay RGB16 stage, then
    /// one-frame renders stepping forward with a fresh and a kept decoder.
    #[test]
    #[ignore]
    fn preview_throughput() {
        let dir = std::env::temp_dir().join(format!("abner-preview-bench-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("bench.mp4");
        assert!(std::process::Command::new("ffmpeg")
            .args(["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=3840x2160:rate=24:duration=3",
                "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-g", "48"])
            .arg(&input).status().unwrap().success());
        let info = crate::probe::probe(&input).unwrap();
        // ABNER_BENCH_WORK_MS: what the stage spends per frame (default 0).
        struct Slow(u64);
        struct SlowSession(Box<dyn Session>, u64);
        impl abner_processor_api::Factory for Slow {
            fn descriptor(&self) -> Descriptor { BufferedFactory.descriptor() }
            fn create(&self, w: usize, h: usize, settings: &Value) -> Result<Box<dyn Session>, String> {
                Ok(Box::new(SlowSession(BufferedFactory.create(w, h, settings)?, self.0)))
            }
        }
        impl Session for SlowSession {
            fn process(&mut self, frame: Frame) -> Result<Vec<Frame>, String> {
                std::thread::sleep(Duration::from_millis(self.1));
                self.0.process(frame)
            }
            fn finish(&mut self) -> Result<Vec<Frame>, String> { self.0.finish() }
            fn output_dimensions(&self) -> [usize; 2] { self.0.output_dimensions() }
            fn cancellation(&self) -> Cancellation { self.0.cancellation() }
            fn progress(&self) -> Progress { self.0.progress() }
        }
        let work = std::env::var("ABNER_BENCH_WORK_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
        let mut registry = Registry::default();
        registry.register(Box::new(Slow(work))).unwrap();
        let chain = vec![("example.buffered".to_string(), json!({}))];
        let pair = 3840 * 2160 * 4 * 2;
        let request = |target: Option<f64>, budget: usize| Request {
            inputs: Default::default(), generation: 1, chain: chain.clone(), target,
            info: info.clone(), start: 0.0, end: None, cancel: Cancellation::default(), budget,
        };
        let (tx, rx) = mpsc::sync_channel(64);
        let drain = std::thread::spawn(move || rx.iter().filter(|e| matches!(e, Event::Frame(..))).count());
        let t = Instant::now();
        render(&registry, &request(None, 24 * pair), &tx, None, None).unwrap();
        eprintln!("segment, 24 frames: {:.0} ms", t.elapsed().as_secs_f64() * 1e3);
        let period = 1. / 24.;
        let t = Instant::now();
        for i in 0..6 {
            render(&registry, &request(Some((30 + i) as f64 * period), pair), &tx, None, None).unwrap();
        }
        eprintln!("6 one-frame renders, fresh decoder: {:.0} ms", t.elapsed().as_secs_f64() * 1e3);
        let mut kept = Kept::default();
        render_with(&registry, &request(Some(29. * period), pair), &tx, None, None, &mut kept).unwrap();
        let t = Instant::now();
        for i in 0..6 {
            render_with(&registry, &request(Some((30 + i) as f64 * period), pair), &tx, None, None, &mut kept).unwrap();
        }
        eprintln!("6 one-frame renders, kept decoder: {:.0} ms", t.elapsed().as_secs_f64() * 1e3);
        let t = Instant::now();
        for _ in 0..6 {
            check_processable(&info.path).unwrap();
        }
        eprintln!("6 metadata checks: {:.1} ms", t.elapsed().as_secs_f64() * 1e3);
        drop(tx);
        drain.join().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The preview worker keeps its decoder between renders (audit P4): from
    /// wherever the last render left it, every render delivers exactly what a
    /// fresh decoder does, targeted or segment, forwards or back.
    #[test]
    fn kept_decoder_renders_what_a_fresh_one_does() {
        let mut registry = Registry::default();
        registry.register(Box::new(BufferedFactory)).unwrap();
        let fixture = crate::native_decode_tests::Fixture::new();
        let info = crate::probe::probe(&fixture.path).unwrap();
        let chain = vec![("example.buffered".to_string(), json!({}))];
        let period = 1001. / 24000.;
        let run = |kept: &mut Kept, target: Option<f64>, start: f64| {
            let request = Request {
                inputs: Default::default(),
                generation: 1, chain: chain.clone(), target,
                info: info.clone(), start, end: None, cancel: Cancellation::default(),
                budget: DEFAULT_PREVIEW_BYTES,
            };
            let (tx, rx) = mpsc::sync_channel(64);
            render_with(&registry, &request, &tx, None, None, kept).unwrap();
            drop(tx);
            rx.iter().filter_map(|e| match e {
                Event::Frame(_, p) => Some((p.pts, p.source_pts, p.changed, p.after.to_vec())),
                _ => None,
            }).collect::<Vec<_>>()
        };
        let mut kept = Kept::default();
        for (target, start) in [(Some(3. * period), 0.), (Some(2. * period), 0.), (None, 0.),
            (Some(8. * period), 0.), (None, 5. * period), (Some(9. * period), 0.), (None, 0.)] {
            let fresh = run(&mut Kept::default(), target, start);
            assert!(!fresh.is_empty());
            assert!(run(&mut kept, target, start) == fresh, "{target:?} from {start}");
            assert!(kept.decoder.is_some());
        }
    }

    /// A processor that can reset is created once: across an export's kept
    /// ranges and across preview renders with the same settings. `Buffered`
    /// refuses discontinuous time, so a reset that kept its state would fail
    /// the second range, and a preview stopped at its frame leaves a frame
    /// buffered that the next render must not see.
    #[test]
    fn resettable_sessions_are_created_once_per_settings() {
        type Count = Arc<std::sync::atomic::AtomicUsize>;
        struct Reusable(Count, Count);
        struct ReusableSession(Box<dyn Session>, [usize; 2], Count);
        impl abner_processor_api::Factory for Reusable {
            fn descriptor(&self) -> Descriptor { BufferedFactory.descriptor() }
            fn create(&self, w: usize, h: usize, settings: &Value) -> Result<Box<dyn Session>, String> {
                self.0.fetch_add(1, Ordering::Relaxed);
                Ok(Box::new(ReusableSession(BufferedFactory.create(w, h, settings)?, [w, h], self.1.clone())))
            }
        }
        impl Session for ReusableSession {
            fn process(&mut self, frame: Frame) -> Result<Vec<Frame>, String> { self.0.process(frame) }
            fn finish(&mut self) -> Result<Vec<Frame>, String> { self.0.finish() }
            fn reset(&mut self) -> bool {
                self.2.fetch_add(1, Ordering::Relaxed);
                self.0 = abner_processor_api::Factory::create(&BufferedFactory, self.1[0], self.1[1], &json!({})).unwrap();
                true
            }
            fn output_dimensions(&self) -> [usize; 2] { self.0.output_dimensions() }
            fn cancellation(&self) -> Cancellation { self.0.cancellation() }
            fn progress(&self) -> Progress { self.0.progress() }
        }
        let (created, resets) = (Count::default(), Count::default());
        let mut registry = Registry::default();
        registry.register(Box::new(Reusable(created.clone(), resets.clone()))).unwrap();
        let fixture = crate::native_decode_tests::Fixture::new();
        let info = crate::probe::probe(&fixture.path).unwrap();
        let chain = vec![("example.buffered".to_string(), json!({}))];
        let period = 1001. / 24000.;
        let mut frames = 0;
        crate::media_io::pipeline_export(
            &info, &fixture.dir.join("ranges.mov"), &[(0., 4. * period), (6. * period, 12. * period)],
            &registry, &chain, true, None, &Cancellation::default(), &Mutex::default(),
            |_| { frames += 1; Ok(()) },
        ).unwrap();
        assert_eq!(frames, 10);
        assert_eq!((created.load(Ordering::Relaxed), resets.load(Ordering::Relaxed)), (1, 1));
        let mut pool = Kept::default();
        let request = |chain: &Vec<(String, Value)>, target: Option<f64>| Request {
            inputs: Default::default(),
            generation: 1, chain: chain.clone(), target,
            info: info.clone(), start: 0.0, end: None, cancel: Cancellation::default(),
            budget: DEFAULT_PREVIEW_BYTES,
        };
        let full = |pool: &mut Kept, chain: &Vec<(String, Value)>| {
            let (tx, rx) = mpsc::sync_channel(64);
            render_with(&registry, &request(chain, None), &tx, None, None, pool).unwrap();
            drop(tx);
            rx.iter().filter(|e| matches!(e, Event::Frame(..))).count()
        };
        // A targeted render stops with a frame buffered; the full render after it
        // reuses the session and still sees every frame, from the start.
        let (tx, _rx) = mpsc::sync_channel(64);
        render_with(&registry, &request(&chain, Some(3. * period)), &tx, None, None, &mut pool).unwrap();
        let fresh = full(&mut Default::default(), &chain);
        let (made, reset) = (created.load(Ordering::Relaxed), resets.load(Ordering::Relaxed));
        assert_eq!(full(&mut pool, &chain), fresh);
        assert_eq!(full(&mut pool, &chain), fresh);
        assert_eq!((created.load(Ordering::Relaxed) - made, resets.load(Ordering::Relaxed) - reset), (0, 2));
        // Other settings are another session.
        let other = vec![("example.buffered".to_string(), json!({"strength": 1.0}))];
        assert_eq!(full(&mut pool, &other), fresh);
        assert_eq!(created.load(Ordering::Relaxed) - made, 1);
        assert_eq!(pool.sessions.len(), 1);
        // The decoder stayed with the worker for the next render.
        assert!(pool.decoder.is_some());
    }

    #[test]
    fn preview_drains_buffered_tail_and_matches_fractional_rate_source() {
        let dir = std::env::temp_dir().join(format!(
            "abner-preview-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(dir.clone());
        let path = dir.join("synthetic.mkv");
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=64x64:rate=24000/1001",
                "-frames:v",
                "6",
                // Supported H.264: lossless transform bypass has no software decode path.
                "-c:v",
                "libx264",
                "-crf",
                "18",
                // Frame 4 is a sync sample: preview seeks must land even
                // without a preceding cached span to verify the target.
                "-g",
                "2",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
        let info = crate::probe::probe(&path).unwrap();
        let r = Request {
            inputs:Default::default(),
            generation: 7,
            chain: vec![("example.buffered".into(), json!({}))],
            target: None,
            info: info.clone(),
            start: 0.0,
            end: None,
            cancel: Cancellation::default(),
            budget: DEFAULT_PREVIEW_BYTES,
        };
        let (tx, rx) = mpsc::sync_channel(FRAMES + 2);
        render(&registry(), &r, &tx, None, None).unwrap();
        let mut frames = vec![];
        while let Ok(Event::Frame(g, f)) = rx.try_recv() {
            assert_eq!(g, 7);
            assert!(!f.changed);
            // Plugins get the source at its native size, never a proxy.
            assert_eq!(f.after.len(), (info.width * info.height * 4) as usize);
            frames.push(f);
        }
        assert_eq!(frames.len(), 6);
        assert_eq!(frames[0].pts, 0.0);
        assert!(frames.windows(2).all(|f| f[1].pts > f[0].pts));
        // A native RGBA-only session must survive the spatial/reporting wrappers
        // and reach the display without an intermediate RGB16 plugin contract.
        struct NativeRgba([usize; 2]);
        impl Session for NativeRgba {
            fn format_pairs(&self) -> Vec<abner_processor_api::FormatPair> { vec![abner_processor_api::FormatPair::same(PixelFormat::Rgba8)] }
            fn configure_format(&mut self, p: abner_processor_api::FormatPair) -> Result<(), String> {
                assert_eq!(p, abner_processor_api::FormatPair::same(PixelFormat::Rgba8)); Ok(())
            }
            fn process_video(&mut self, f: VideoFrame) -> Result<Vec<VideoFrame>, String> { Ok(vec![f]) }
            fn finish_video(&mut self) -> Result<Vec<VideoFrame>, String> { Ok(vec![]) }
            fn output_dimensions(&self) -> [usize;2] { self.0 }
            fn cancellation(&self) -> Cancellation { Cancellation::default() }
            fn progress(&self) -> Progress { Progress { phase:"native".into(),completed:0,total:None } }
        }
        struct NativeFactory;
        impl abner_processor_api::Factory for NativeFactory {
            fn descriptor(&self) -> Descriptor { Descriptor {id:"native".into(),name:"Native".into(),settings_schema:json!({}),presets:vec![]} }
            fn create(&self,w:usize,h:usize,_:&serde_json::Value)->Result<Box<dyn Session>,String> {Ok(Box::new(NativeRgba([w,h])))}
        }
        let mut native_registry=Registry::default();native_registry.register(Box::new(NativeFactory)).unwrap();
        let native = Request { chain:vec![("native".into(),json!({}))], inputs:Default::default(),generation:10,target:None,info:info.clone(),start:0.,end:None,cancel:Cancellation::default(),budget:DEFAULT_PREVIEW_BYTES };
        render(&native_registry,&native,&tx,None,None).unwrap();
        let mut native_count=0;
        while let Ok(Event::Frame(_,f))=rx.try_recv() { assert!(!f.changed);native_count+=1; }
        assert_eq!(native_count,6);
        // A budget too small for one native pair refuses, naming the config key.
        let starved = Request {
            inputs:Default::default(),
            generation: 8,
            chain: r.chain.clone(),
            target: None,
            info: info.clone(),
            start: 0.0,
            end: None,
            cancel: Cancellation::default(),
            budget: 1024,
        };
        let err = render(&registry(), &starved, &tx, None, None).unwrap_err();
        assert!(err.contains("preview_cache_mb"), "{err}");
        // Downsize input: the stage sees a 1/2 frame and its 2x model lands
        // back at the source size; without it the 2x model doubles the frame.
        for (settings, expect) in [
            (json!({DOWNSIZE_KEY: 2}), [info.width, info.height]),
            (json!({"scale": 2}), [info.width * 2, info.height * 2]),
        ] {
            let scaled = Request {
                inputs: Default::default(),
                generation: 8,
                chain: vec![("example.scaling".into(), settings.clone())],
                target: Some(frames[1].pts),
                info: info.clone(),
                start: 0.0,
                end: None,
                cancel: Cancellation::default(),
                budget: DEFAULT_PREVIEW_BYTES,
            };
            render(&registry(), &scaled, &tx, None, None).unwrap();
            let mut got = vec![];
            while let Ok(event) = rx.try_recv() {
                if let Event::Frame(_, f) = event {
                    got.push(f);
                }
            }
            assert_eq!(got.len(), 1, "{settings}");
            assert_eq!(got[0].output, expect, "{settings}");
            assert_eq!(got[0].after.len(), (expect[0] * expect[1] * 4) as usize);
            assert_eq!(got[0].downsized, settings.get(DOWNSIZE_KEY).is_some());
        }
        let limited = Request {
            inputs:Default::default(),
            generation: 9,
            chain: r.chain.clone(),
            target: None,
            info: info.clone(),
            start: 0.0,
            end: Some(0.1),
            cancel: Cancellation::default(),
            budget: DEFAULT_PREVIEW_BYTES,
        };
        render(&registry(), &limited, &tx, None, None).unwrap();
        let mut limited_count = 0;
        while let Ok(Event::Frame(_, f)) = rx.try_recv() {
            assert!(f.pts < 0.1);
            limited_count += 1;
        }
        assert_eq!(
            limited_count, 3,
            "a preview session must stop and drain at a timeline boundary"
        );
        // Two buffering stages must flush in order and publish ONLY the requested frame.
        let single = Request {
            inputs:Default::default(),
            generation: 12,
            chain: vec![
                ("example.buffered".into(), json!({})),
                ("example.buffered".into(), json!({})),
            ],
            target: Some(frames[2].pts),
            info: info.clone(),
            start: 0.0,
            end: None,
            cancel: Cancellation::default(),
            budget: DEFAULT_PREVIEW_BYTES,
        };
        render(&registry(), &single, &tx, None, None).unwrap();
        let mut selected = vec![];
        while let Ok(event) = rx.try_recv() {
            if let Event::Frame(_, f) = event {
                selected.push(f);
            }
        }
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].pts, frames[2].pts);
        assert!(!selected[0].changed);
        // An isolated input is flushed through a buffering stage without
        // feeding preceding history or starting a second batch.
        struct GuardFactory(Arc<std::sync::atomic::AtomicUsize>);
        struct GuardSession(Box<dyn Session>, Arc<std::sync::atomic::AtomicUsize>);
        impl abner_processor_api::Factory for GuardFactory {
            fn descriptor(&self) -> Descriptor { BufferedFactory.descriptor() }
            fn create(&self, w: usize, h: usize, settings: &Value) -> Result<Box<dyn Session>, String> {
                Ok(Box::new(GuardSession(BufferedFactory.create(w, h, settings)?, self.0.clone())))
            }
        }
        impl Session for GuardSession {
            fn process(&mut self, frame: Frame) -> Result<Vec<Frame>, String> {
                self.1.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                self.0.process(frame)
            }
            fn finish(&mut self) -> Result<Vec<Frame>, String> { self.0.finish() }
            fn output_dimensions(&self) -> [usize; 2] { self.0.output_dimensions() }
            fn cancellation(&self) -> Cancellation { self.0.cancellation() }
            fn progress(&self) -> Progress { self.0.progress() }
        }
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut guarded = Registry::default();
        guarded.register(Box::new(GuardFactory(calls.clone()))).unwrap();
        let first = Request {
            inputs:Default::default(),
            generation: 12, chain: r.chain.clone(), target: Some(0.0),
            info: info.clone(), start: 0.0, end: None, cancel: Cancellation::default(), budget: r.budget,
        };
        let (guard_tx, guard_rx) = mpsc::sync_channel(FRAMES + 2);
        render(&guarded, &first, &guard_tx, None, None).unwrap();
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);
        let delivered: Vec<_> = guard_rx.try_iter().filter_map(|event| match event {
            Event::Frame(g, f) => Some((g, f.pts)), _ => None,
        }).collect();
        assert_eq!(delivered, [(12, 0.0)]);
        // Every previewable processor late in the source receives only the target,
        // rather than rendering and discarding every preceding frame.
        struct IndependentFactory(Arc<std::sync::atomic::AtomicUsize>, InputRequirement);
        impl abner_processor_api::Factory for IndependentFactory {
            fn descriptor(&self) -> Descriptor { ScalingFactory.descriptor() }
            fn capabilities(&self) -> Capabilities {
                Capabilities { role: Role::Processor, input: self.1 }
            }
            fn create(&self, w: usize, h: usize, settings: &Value) -> Result<Box<dyn Session>, String> {
                Ok(Box::new(GuardSession(ScalingFactory.create(w, h, settings)?, self.0.clone())))
            }
        }
        for requirement in [InputRequirement::IndependentFrame, InputRequirement::Unspecified,
            InputRequirement::Recurrent { startup_frames: 4 },
            InputRequirement::Batch { min_frames: 4, max_frames: 8 },
            InputRequirement::Window { before: 2, after: 2 }] {
            calls.store(0, std::sync::atomic::Ordering::Relaxed);
            let mut independent = Registry::default();
            independent.register(Box::new(IndependentFactory(calls.clone(), requirement))).unwrap();
            let late = Request {
                chain: vec![("example.scaling".into(), json!({}))],
                target: Some(frames[4].pts),
                inputs: Default::default(), generation: 13, info: info.clone(),
                start: 0.0, end: None, cancel: Cancellation::default(), budget: r.budget
            };
            render(&independent, &late, &guard_tx, None, None).unwrap();
            assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);
            let delivered: Vec<_> = guard_rx.try_iter().filter_map(|event| match event {
                Event::Frame(_, f) => Some(f.source_pts), _ => None,
            }).collect();
            assert_eq!(delivered.len(), 1);
            assert!((delivered[0] - frames[4].pts).abs() < 1e-6);
        }
        // Render, move, render again with slightly different header/decoder
        // rates. A valid landing can lie outside the old nominal tolerance;
        // its completed output must still be visible at the requested position.
        let mut previews = Vec::new();
        let later = frames[4].pts + 0.499 / info.fps;
        let mut rounded_info = info.clone();
        rounded_info.fps = 25.0;
        for target in [0.0, later] {
            let request = Request {
                inputs: Default::default(), generation: 20, chain: r.chain.clone(),
                target: Some(target), info: rounded_info.clone(), start: 0.0, end: None,
                cancel: Cancellation::default(), budget: r.budget,
            };
            render(&registry(), &request, &guard_tx, None, None).unwrap();
            let mut output: Vec<_> = guard_rx.try_iter().filter_map(|e| match e {
                Event::Frame(_, f) => Some(f), _ => None,
            }).collect();
            assert_eq!(output.len(), 1);
            assert_eq!(output[0].pts, target);
            previews.push(output.remove(0));
        }
        assert!((previews[1].source_pts - later).abs() > 0.51 / rounded_info.fps);
        let mut display = Panel::default();
        display.frames = previews;
        display.rate = info.fps;
        display.time = later;
        assert_eq!(display.shown().unwrap().pts, later);
        display.time = 0.0;
        assert_eq!(display.shown().unwrap().pts, 0.0);
        let mut transport = Panel::default();
        transport.duration = info.duration;
        transport.rate = info.fps;
        transport.time = 0.0;
        let track = transport.timeline(PageViewport::new((1280.0, 900.0), true));
        let expected = (info.duration * 0.6 * info.fps).floor() / info.fps;
        assert_eq!(transport.pointer_time(track.x + track.w * 0.6, track), expected);
        transport.step(1);
        assert!((transport.take_seek().unwrap() - 1.0 / info.fps).abs() < 1e-6);
        // Already-cancelled requests must never publish output.
        r.cancel.cancel();
        assert!(render(&registry(), &r, &tx, None, None).is_err());
        assert!(rx.try_recv().is_err());
        // Late events from an old settings generation must never become uploads.
        let mut panel = Panel::default();
        panel.open = true;
        panel.generation = 8;
        panel.context = Some((info.path.clone(), 0.0f64.to_bits(), None));
        panel.worker = Some(Worker {
            active: Arc::new(Mutex::new(Vec::new())),
            mailbox: Arc::new((
                Mutex::new(Mailbox {
                    pending: None,
                    stop: false,
                    release: false,
                }),
                Condvar::new(),
            )),
            rx,
            live: LiveProgress::default(),
        });
        tx.send(Event::Frame(7, frames.remove(0))).unwrap();
        let mut uploads = vec![];
        panel.tick(&info, 0.0, None, &mut uploads, 1);
        assert!(uploads.is_empty());
        assert!(panel.frames.is_empty());
        panel.frames = vec![mark(0.0), mark(0.1)];
        panel.tick(&info, 0.2, None, &mut uploads, 1);
        assert_eq!(panel.frames.len(), 2, "seeking must preserve valid marks");
        let generation = panel.generation;
        let live = panel.worker.as_ref().unwrap().live.clone();
        let feedback = |done, total| StageFeedback {
            name: "Example stage".into(), index: 1, count: 2,
            progress: Progress { phase: "Tiles".into(), completed: done, total },
            frame: None,
            rates: StageClock::new(Instant::now()).rates,
        };
        panel.busy = true;
        *live.lock().unwrap() = Some((generation - 1, feedback(10, Some(10))));
        panel.tick(&info, 0.2, None, &mut uploads, 1);
        assert!(panel.feedback.is_none(), "cancelled jobs must not replace live progress");
        for done in 0..=50 {
            *live.lock().unwrap() = Some((generation, feedback(done, Some(100))));
        }
        // Input-channel updates cannot hide a newer in-flight tile update.
        tx.send(Event::Progress(generation, 1, 24)).unwrap();
        panel.tick(&info, 0.2, None, &mut uploads, 1);
        assert_eq!(panel.feedback.as_ref().unwrap().fraction(), Some(0.5));
        *live.lock().unwrap() = Some((generation, feedback(0, None)));
        panel.tick(&info, 0.2, None, &mut uploads, 1);
        assert!(panel.feedback.as_ref().unwrap().fraction().is_none());
        tx.send(Event::Done(generation, Err("example failure".into()))).unwrap();
        *live.lock().unwrap() = Some((generation, feedback(100, Some(100))));
        panel.tick(&info, 0.2, None, &mut uploads, 1);
        assert_eq!(panel.render_result, Some(false), "a failed preview is never 100% complete");
        assert_eq!(panel.render_error.as_deref(), Some("example failure"));
        let mut items = vec![];
        let viewport = PageViewport::new((1280.0, 720.0), true);
        panel.draw_progress(&mut items, viewport, Panel::bounds(viewport.size));
        assert!(items.is_empty(), "no panel before a preview was asked for");
        panel.log.shown = true;
        panel.draw_progress(&mut items, viewport, Panel::bounds(viewport.size));
        let has = |items: &[Item], s: &str| items.iter().any(|i| matches!(i, Item::Text(t) if t.text == s));
        assert!(has(&items, "example failure") && has(&items, "Render Log") && has(&items, "Failed · 0.0s"),
            "a failure shows its message");
        assert_eq!(panel.bar_preview_label(), "Redo");
        assert!(!items.iter().any(|i| matches!(i, Item::Text(t) if t.tooltip)), "the log has no tooltips");
        // More lines than the panel has rows: the wheel reads back, a new
        // line leaves the rows on screen where they are.
        for n in 0..10 { panel.log_push(LogKind::Info, format!("line {n}")); }
        let area = panel.log_area(viewport);
        let over = (area.x + 20.0, area.y + 5.0);
        assert!(panel.scroll(LOG_PITCH * 3.0, over, viewport));
        assert_eq!(panel.log.scroll, LOG_PITCH * 3.0);
        let mut items = vec![];
        panel.draw_progress(&mut items, viewport, Panel::bounds(viewport.size));
        assert!(has(&items, "line 6") && !has(&items, "line 9") && !has(&items, "line 1"));
        // To the pixel: half a row further shows part of the row above too.
        assert!(panel.scroll(LOG_PITCH * 0.5, over, viewport));
        let mut items = vec![];
        panel.draw_progress(&mut items, viewport, Panel::bounds(viewport.size));
        assert!(has(&items, "line 6") && has(&items, "line 1") && !has(&items, "line 0"));
        assert!(panel.scroll(-LOG_PITCH * 0.5, over, viewport));
        panel.log_push(LogKind::Info, "later");
        let mut items = vec![];
        panel.draw_progress(&mut items, viewport, Panel::bounds(viewport.size));
        assert!(has(&items, "line 6") && !has(&items, "later"));
        assert!(panel.scroll(-1e4, over, viewport));
        assert_eq!(panel.log.scroll, 0.0);
        assert!(panel.scroll(1e4, over, viewport));
        assert_eq!(panel.log.scroll, panel.log_overflow(viewport));
        panel.log.scroll = 0.0;
        assert!(!panel.busy);
        panel.request_preview();
        assert!(panel.feedback.is_none() && panel.render_result.is_none());
        assert!(panel.render_error.is_none(), "Redo clears the failure");
        panel.tick(&info, 0.2, None, &mut uploads, 1);
        assert!(panel.busy);
        let generation = panel.generation;
        tx.send(Event::Frame(generation, mark(0.0))).unwrap();
        tx.send(Event::Done(generation, Ok(()))).unwrap();
        let mut diagnostic = feedback(1, None);
        diagnostic.progress.phase = "12 unresolved pixels".into();
        *live.lock().unwrap() = Some((generation, diagnostic));
        panel.tick(&info, 0.2, None, &mut uploads, 1);
        assert_eq!(panel.render_result, Some(true));
        assert!(panel.status.contains("no pixels changed"));
        assert_eq!(panel.feedback.as_ref().unwrap().progress.phase, "12 unresolved pixels");
        panel.request_preview();
        assert_eq!(panel.changed_count, 0);
        panel.close();
        panel.enter();
        assert_eq!(
            panel.frames.len(),
            3,
            "changing workspace preserves old and new renders at overlapping timestamps"
        );
    }
    struct Named(&'static str);
    impl abner_processor_api::Factory for Named {
        fn descriptor(&self) -> Descriptor {
            let mut d = BufferedFactory.descriptor();
            d.id = self.0.into();
            d
        }
        fn create(
            &self,
            w: usize,
            h: usize,
            s: &Value,
        ) -> Result<Box<dyn abner_processor_api::Session>, String> {
            BufferedFactory.create(w, h, s)
        }
    }
    fn mark(pts: f64) -> Preview {
        Preview {
            downsized: false,
            after: Arc::new(vec![0; 16]),
            changed: false,
            output: [2, 2],
            pts,
            duration: 1.0 / 24.0,
            source_pts: pts,
            elapsed: 1.0,
            render: pts.to_bits(),
        }
    }
    #[test]
    fn process_selector_compares_and_swaps_the_current_pair() {
        let mut panel = Panel::default();
        panel.enter();
        panel.source_dims = [320, 180];
        panel.source = 2;
        panel.frames.push(mark(0.));
        let viewport = PageViewport::new((1280., 800.), true);
        let canvas = panel.canvas_layout(viewport);
        let settings = crate::config::Config::default().compare;
        let pictures = |panel: &Panel| {
            let mut items = Vec::new();
            panel.draw_preview(&mut items, canvas.r, 3, (1., (0.5, 0.5)), true, &settings,
                |items, video| video.draw(items, false));
            items.into_iter().filter_map(|item| match item {
                Item::Video { a, b, mode, .. } => Some((a, b, mode)), _ => None,
            }).collect::<Vec<_>>()
        };
        for label in ["Single", "Wipe", "Blend", "Checker", "Difference", "Side by side"] {
            // The row rests on the shown picture, which a view change moves.
            let button = panel.selector_board(viewport).view_buttons(Mode::Overlay)
                .into_iter().find(|b| b.label == label).unwrap();
            panel.click(button.r.x + 3., button.r.y + 3., viewport);
            assert_eq!(panel.comparison, button.action);
            let (a, b) = if panel.show_rendered { (4, 2) } else { (2, 4) };
            let expected = |a, b| match button.action {
                Mode::Overlay => vec![(a, a, VideoMode::Tex)],
                Mode::SideBySide => vec![(a, a, VideoMode::Tex), (b, b, VideoMode::Tex)],
                Mode::Split => vec![(a, b, VideoMode::Split)],
                Mode::Blend => vec![(a, b, VideoMode::Blend)],
                Mode::Delta => vec![(a, b, VideoMode::Delta)],
                Mode::Checker => vec![(a, b, VideoMode::Checker)],
            };
            assert_eq!(pictures(&panel), expected(a, b));
            assert!(panel.key(Key::Tab));
            assert_eq!(pictures(&panel), expected(b, a));
        }
        panel.time = 2.;
        let before = (panel.comparison, panel.show_rendered);
        let single = &canvas.view_buttons(Mode::Overlay)[0];
        panel.click(single.r.x + 3., single.r.y + 3., viewport);
        panel.key(Key::Tab);
        assert_eq!((panel.comparison, panel.show_rendered), before);
        assert_eq!(pictures(&panel), vec![(2, 2, VideoMode::Tex)]);
    }

    #[test]
    fn preview_ribbons_follow_the_displayed_frame_and_cell() {
        let mut panel = Panel::default();
        panel.source_dims = [320, 180];
        panel.begin_render(0., "frame");
        panel.renders[0].chain = "Proteus".into();
        panel.renders[0].rate = 59.94;
        let mut frame = mark(0.);
        frame.render = panel.rendering;
        panel.frames.push(frame);
        panel.begin_render(1., "frame");
        let ribbons = |panel: &Panel, show_ui| {
            let mut items = Vec::new();
            let area = RectPx { x: 0., y: 0., w: 800., h: 480. };
            panel.draw_preview(&mut items, area, 1, (1., (0.5, 0.5)), show_ui,
                &crate::config::Config::default().compare, |items, video| video.draw(items, false));
            items.into_iter().flat_map(|item| match item {
                Item::Text(t) => vec![t.text],
                Item::SourceFormatTags { lead, title, .. } =>
                    vec![title.map_or_else(|| lead.0.clone(), |title| format!("{title} [{}]", lead.0))],
                _ => Vec::new(),
            }).collect::<Vec<_>>()
        };
        assert_eq!(ribbons(&panel, true), ["Proteus [RENDER]"]);
        assert_eq!(ribbons(&panel, false), ["Proteus [RENDER]"]);
        panel.comparison = Mode::SideBySide;
        assert_eq!(ribbons(&panel, true), ["Proteus [RENDER]", "SOURCE"]);
        panel.show_rendered = false;
        assert_eq!(ribbons(&panel, true), ["SOURCE", "Proteus [RENDER]"]);
        panel.comparison = Mode::Blend;
        assert_eq!(ribbons(&panel, true), ["SOURCE", "Proteus [RENDER]"]);
        panel.time = 2.;
        panel.show_rendered = true;
        assert_eq!(ribbons(&panel, true), ["SOURCE"]);
        assert_eq!(ribbons(&panel, false), ["SOURCE"]);
    }

    #[test]
    fn retimed_comparison_uses_output_span_in_window_and_fullscreen() {
        let mut p = Panel::default();
        p.open = true;
        p.fps = 24.0;
        p.rate = 12.0;
        p.retimed = true;
        let mut frame = mark(0.0);
        frame.duration = 1.0 / 12.0;
        p.frames.push(frame);
        // Still inside this output frame, beyond the source-grid tolerance.
        p.time = 0.06;
        for show_ui in [true, false] {
            let mut items = vec![];
            p.draw(&mut items, PageViewport::new((1280.0, 720.0), true), 1, (1.0, (0.5, 0.5)), show_ui, &crate::config::Config::default().compare, |items, video| video.draw(items, true));
            assert!(items.iter().any(|i| matches!(i, Item::Video { a: 2, .. })));
        }
        p.key(Key::Tab);
        assert!(!p.show_rendered);
        p.key(Key::Tab);
        assert!(p.show_rendered);
    }
    #[test]
    fn choices_explain_themselves_in_the_tooltip() {
        let f = fields(&json!({"properties":{"mode":{
            "title":"Mode","description":"What the preview shows.","default":"loo",
            "oneOf":[
                {"const":"loo","title":"Leave-one-out","description":"Rebuilds each frame from its neighbours."},
                {"const":"mid","title":"In-between"}
            ]}}}));
        let mode = &f[0];
        assert!(matches!(&mode.kind, Kind::Enum(c) if c.len() == 2));
        assert_eq!(defaults(&f), json!({"mode":"loo"}));
        assert_eq!(mode.shown(&json!("loo")), "Leave-one-out");
        assert_eq!(
            mode.tooltip(&json!("loo")).unwrap(),
            "What the preview shows.\n\nLeave-one-out: Rebuilds each frame from its neighbours."
        );
        // A choice without its own text still shows the setting's.
        assert_eq!(mode.tooltip(&json!("mid")).unwrap(), "What the preview shows.");
        let bare = fields(&json!({"properties":{"n":{"type":"integer","minimum":0,"maximum":4}}}));
        assert_eq!(bare[0].tooltip(&json!(2)), None, "no description, no tooltip");
    }
    #[test]
    fn rates_stay_exact_rationals() {
        assert_eq!(rational(24.0), [24, 1]);
        assert_eq!(rational(24000.0 / 1001.0), [24000, 1001]);
        assert_eq!(rational(30000.0 / 1001.0), [30000, 1001]);
        assert_eq!(rational(12.5), [12500, 1000], "else to a thousandth");
    }
    /// A retimer: every input frame, then a copy half a period later with
    /// its pixels inverted, so a new frame is told from an original.
    struct Doubler;
    impl abner_processor_api::Factory for Doubler {
        fn descriptor(&self) -> Descriptor {
            Descriptor { id: "example.double".into(), name: "Double rate".into(), settings_schema: json!({}), presets: vec![] }
        }
        fn output_rate(&self, _: &Value, r: Rate) -> Result<Rate, String> {
            Ok([r[0] * 2, r[1]])
        }
        fn create(&self, w: usize, h: usize, _: &Value) -> Result<Box<dyn Session>, String> {
            struct S([usize; 2], Cancellation);
            impl Session for S {
                fn process(&mut self, f: Frame) -> Result<Vec<Frame>, String> {
                    let half = f.duration / 2;
                    let between = Frame {
                        width: f.width,
                        height: f.height,
                        pixels: f.pixels.iter().map(|p| u16::MAX - p).collect(),
                        pts: f.pts + half,
                        duration: f.duration - half,
                        time_base: f.time_base,
                    };
                    Ok(vec![Frame { duration: half, ..f }, between])
                }
                fn finish(&mut self) -> Result<Vec<Frame>, String> {
                    Ok(vec![])
                }
                fn output_dimensions(&self) -> [usize; 2] {
                    self.0
                }
                fn cancellation(&self) -> Cancellation {
                    self.1.clone()
                }
                fn progress(&self) -> Progress {
                    Progress { phase: String::new(), completed: 0, total: None }
                }
            }
            Ok(Box::new(S([w, h], Cancellation::default())))
        }
    }
    #[test]
    fn retimed_chain_pairs_new_frames_with_the_previous_original() {
        let dir = std::env::temp_dir().join(format!("abner-retime-{}", std::process::id()));
        let _ = std::fs::create_dir(&dir);
        let path = dir.join("retime.mp4");
        let status = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=64x64:rate=24", "-frames:v", "6",
                "-c:v", "libx264", "-crf", "18", "-pix_fmt", "yuv420p"])
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
        let info = crate::probe::probe(&path).unwrap();
        let mut reg = Registry::default();
        reg.register(Box::new(Doubler)).unwrap();
        let chain = vec![("example.double".to_string(), json!({}))];
        assert_eq!(chain_rate(&reg, &chain, info.fps).unwrap(), [48, 1]);
        let request = |generation, target| Request {
            inputs:Default::default(),
            generation,
            chain: chain.clone(),
            target,
            info: info.clone(),
            start: 0.0,
            end: None,
            cancel: Cancellation::default(),
            budget: DEFAULT_PREVIEW_BYTES,
        };
        let (tx, rx) = mpsc::sync_channel(64);
        render(&reg, &request(1, None), &tx, None, None).unwrap();
        let frames: Vec<Preview> = rx.try_iter().filter_map(|e| match e { Event::Frame(_, f) => Some(f), _ => None }).collect();
        assert_eq!(frames.len(), 12, "two output frames per source frame");
        let period = 1.0 / 24.0;
        for (k, pair) in frames.chunks(2).enumerate() {
            let source = k as f64 * period;
            assert!((pair[0].pts - source).abs() < 1e-3 && (pair[0].source_pts - source).abs() < 1e-3);
            assert!((pair[1].pts - (source + period / 2.0)).abs() < 1e-3, "new frame lands mid-period");
            // The new frame's A side is the original it follows, not a gap.
            assert!((pair[1].source_pts - source).abs() < 1e-3);
            assert!(pair[1].changed, "the new frame differs from the original it follows");
        }
        let mut bounded = request(3, None);
        bounded.budget = 5 * 64 * 64 * 4;
        render(&reg, &bounded, &tx, None, None).unwrap();
        let bounded: Vec<_> = rx.try_iter().filter_map(|e| match e { Event::Frame(_, f) => Some(f), _ => None }).collect();
        assert_eq!(bounded.len(), 5, "retiming must not exceed the output budget");
        // A frame render returns every output frame its source frame owns.
        render(&reg, &request(2, Some(2.0 * period)), &tx, None, None).unwrap();
        let owned: Vec<Preview> = rx.try_iter().filter_map(|e| match e { Event::Frame(_, f) => Some(f), _ => None }).collect();
        assert_eq!(owned.len(), 2);
        assert!(owned.iter().all(|f| (f.source_pts - 2.0 * period).abs() < 1e-3));

        // The page steps and shows frames at the OUTPUT rate, and seeks the
        // players to the original at or before the playhead.
        let mut p = populated(reg);
        p.open = true;
        let mut uploads = vec![];
        p.tick(&info, 0.0, None, &mut uploads, 1);
        assert!(!p.retimed, "a bypassed retimer leaves the source rate");
        p.enabled[0] = true;
        p.frames = frames;
        p.tick(&info, 2.5 * period, None, &mut uploads, 1);
        assert!(p.retimed && (p.rate - 48.0).abs() < 1e-9);
        let shown = p.shown().unwrap();
        assert!((shown.pts - 2.5 * period).abs() < 1e-3, "the in-between frame is on screen");
        assert_eq!(uploads.len(), 1);
        let seek = p.source_seek(2.5 * period);
        assert!((seek - 1.5 * period).abs() < 1e-9, "half a frame before source frame 2, so the exact seek lands on 2, not 3: {seek}");
        p.step(1);
        assert!((p.take_seek().unwrap() - 3.0 * period).abs() < 1e-9, "one output frame on");
        p.step(-1);
        assert!((p.take_seek().unwrap() - 2.0 * period).abs() < 1e-9, "one output frame back");
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn a_preview_drains_the_frames_a_stage_held_back() {
        /// Completes four frames a call and returns them one at a time.
        struct Four(Vec<Frame>, std::collections::VecDeque<Frame>);
        impl Session for Four {
            fn process(&mut self, f: Frame) -> Result<Vec<Frame>, String> {
                self.0.push(f);
                if self.0.len() == 4 { self.1.extend(self.0.drain(..)); }
                self.drain()
            }
            fn finish(&mut self) -> Result<Vec<Frame>, String> { self.1.extend(self.0.drain(..)); self.drain() }
            fn drain(&mut self) -> Result<Vec<Frame>, String> { Ok(self.1.pop_front().into_iter().collect()) }
            fn output_dimensions(&self) -> [usize; 2] { [64, 64] }
            fn cancellation(&self) -> Cancellation { Cancellation::default() }
            fn progress(&self) -> Progress { Progress::default() }
        }
        struct Make;
        impl abner_processor_api::Factory for Make {
            fn descriptor(&self) -> abner_processor_api::Descriptor {
                abner_processor_api::Descriptor { id: "test.four".into(), name: "Four".into(), settings_schema: json!({}), presets: vec![] }
            }
            fn create(&self, _: usize, _: usize, _: &serde_json::Value) -> Result<Box<dyn Session>, String> {
                Ok(Box::new(Four(vec![], Default::default())))
            }
        }
        let dir = std::env::temp_dir().join(format!("abner-preview-held-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("held.mp4");
        assert!(std::process::Command::new("ffmpeg").args([
            "-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=64x64:rate=30",
            "-frames:v", "10", "-c:v", "libx264", "-pix_fmt", "yuv420p",
        ]).arg(&path).status().unwrap().success());
        let mut registry = Registry::default();
        registry.register(Box::new(Make)).unwrap();
        let request = Request {
            inputs: Default::default(), generation: 1, chain: vec![("test.four".into(), json!({}))], target: None,
            info: crate::probe::probe(&path).unwrap(), start: 0., end: None, cancel: Cancellation::default(),
            budget: DEFAULT_PREVIEW_BYTES,
        };
        let (tx, rx) = mpsc::sync_channel(64);
        render(&registry, &request, &tx, None, None).unwrap();
        let frames: Vec<_> = rx.try_iter().filter_map(|e| match e { Event::Frame(_, f) => Some(f), _ => None }).collect();
        assert_eq!(frames.len(), 10);
        assert!(frames.windows(2).all(|p| (p[0].pts + p[0].duration - p[1].pts).abs() < 0.00001));
        std::fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    fn segment_preview_exceeds_old_frame_limit_and_stops_at_budget_or_boundary() {
        let dir = std::env::temp_dir().join(format!("abner-segment-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("source.mp4");
        assert!(std::process::Command::new("ffmpeg").args([
            "-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=64x64:rate=30",
            "-frames:v", "40", "-c:v", "libx264", "-pix_fmt", "yuv420p",
        ]).arg(&path).status().unwrap().success());
        let info = crate::probe::probe(&path).unwrap();
        let mut request = Request {
            inputs: Default::default(), generation: 1, chain: vec![], target: None,
            info, start: 0., end: None, cancel: Cancellation::default(), budget: 32 * 64 * 64 * 4,
        };
        let (tx, rx) = mpsc::sync_channel(64);
        render(&Registry::default(), &request, &tx, None, None).unwrap();
        let frames: Vec<_> = rx.try_iter().filter_map(|e| match e { Event::Frame(_, f) => Some(f), _ => None }).collect();
        assert_eq!(frames.len(), 32, "segment uses the budget, not the old 24-frame ceiling");
        assert!(frames.windows(2).all(|p| (p[0].pts + p[0].duration - p[1].pts).abs() < 0.00001));
        assert!(frames.iter().map(|f| f.after.len()).sum::<usize>() <= request.budget);
        request.start = 0.5;
        request.end = Some(1.0);
        render(&Registry::default(), &request, &tx, None, None).unwrap();
        let frames: Vec<_> = rx.try_iter().filter_map(|e| match e { Event::Frame(_, f) => Some(f), _ => None }).collect();
        assert_eq!(frames.len(), 15);
        assert!(frames.iter().all(|f| f.pts >= 0.5 && f.pts < 1.0));
        // A length picked beside Render: five frames from frame 10, asked
        // for the way `tick` does, half a frame around the span.
        request.start = 9.5 / 30.0;
        request.end = Some(14.5 / 30.0);
        render(&Registry::default(), &request, &tx, None, None).unwrap();
        let frames: Vec<_> = rx.try_iter().filter_map(|e| match e { Event::Frame(_, f) => Some(f), _ => None }).collect();
        assert_eq!(frames.len(), 5);
        assert!((frames[0].pts - 10.0 / 30.0).abs() < 1e-4);
        let mut panel = populated(registry());
        panel.toggle_enabled(0);
        panel.open = true;
        panel.segment_start = 0.5;
        assert!(panel.key(Key::Render));
        assert_eq!(panel.pending_preview, None, "⌘R writes files on other pages; it previews nothing here");
        assert!(panel.key(Key::Char('P')));
        assert_eq!(panel.pending_preview, Some((0, "segment")));
        assert_eq!(panel.take_seek(), Some(0.5));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ordered_chain_bypass_settings_and_frame_navigation() {
        let mut r = Registry::default();
        r.register(Box::new(Named("example.a"))).unwrap();
        r.register(Box::new(Named("example.b"))).unwrap();
        let mut p = populated(r);
        // Plugins start bypassed; nothing runs until it is ticked.
        assert_eq!(p.enabled, [false, false]);
        assert!(p.chain().is_empty());
        assert!(!p.modifies_video());
        p.enabled[1] = true;
        assert!(p.modifies_video(), "export includes enabled stages after the preview selection");
        p.enabled = vec![true, true];
        assert!(p.modifies_video());
        p.enter();
        p.settings["strength"] = json!(0.8);
        p.changed();
        p.select(1);
        assert_eq!(
            p.chain()
                .iter()
                .map(|(id, _)| id.as_str())
                .collect::<Vec<_>>(),
            ["example.a", "example.b"]
        );
        p.enabled[0] = false;
        p.changed();
        assert_eq!(p.chain().len(), 1);
        p.move_selected(-1);
        assert_eq!(p.descriptors[0].id, "example.b");
        assert!(p.enabled[0]);
        assert!(!p.enabled[1]);
        p.select(1);
        assert_eq!(p.settings["strength"], json!(0.8));
        p.frames = vec![mark(1.0), mark(3.0), mark(7.0)];
        p.time = 3.0;
        p.jump(true);
        assert_eq!(p.take_seek(), Some(7.0));
        p.jump(false);
        assert_eq!(p.take_seek(), Some(1.0));
        p.time = 0.0;
        p.jump(false);
        assert_eq!(p.take_seek(), None);
        p.time = 8.0;
        p.jump(true);
        assert_eq!(p.take_seek(), None);
        let old = p.cancel.clone();
        p.enabled[1] = true; // a different chain: its pixels can't be the old ones
        p.changed();
        assert!(p.frames.is_empty());
        assert!(old.check().is_ok());
        assert!(
            p.pending_preview.is_none(),
            "settings changes must not start expensive inference automatically"
        );
    }
    struct Arithmetic {
        multiply: u16,
        add: u16,
    }
    impl abner_processor_api::Session for Arithmetic {
        fn process(&mut self, mut f: Frame) -> Result<Vec<Frame>, String> {
            for p in &mut f.pixels {
                *p = *p * self.multiply + self.add;
            }
            Ok(vec![f])
        }
        fn finish(&mut self) -> Result<Vec<Frame>, String> {
            Ok(vec![])
        }
        fn output_dimensions(&self) -> [usize; 2] {
            [2, 2]
        }
        fn cancellation(&self) -> Cancellation {
            Cancellation::default()
        }
        fn progress(&self) -> abner_processor_api::Progress {
            abner_processor_api::Progress {
                phase: "test".into(),
                completed: 0,
                total: None,
            }
        }
    }
    #[test]
    fn chain_order_changes_pixels_and_cancellation_prevents_execution() {
        let make = || Frame {
            width: 2,
            height: 2,
            pixels: vec![10; 12],
            pts: 0,
            duration: 1,
            time_base: [1, 24],
        };
        let mut sessions: Vec<Box<dyn abner_processor_api::Session>> = vec![
            Box::new(Arithmetic {
                multiply: 2,
                add: 0,
            }),
            Box::new(Arithmetic {
                multiply: 1,
                add: 3,
            }),
        ];
        let cancel = Cancellation::default();
        assert_eq!(
            process_chain(&mut sessions, 0, vec![make()], &cancel, DEFAULT_PREVIEW_BYTES).unwrap()[0].pixels[0],
            23
        );
        sessions.swap(0, 1);
        assert_eq!(
            process_chain(&mut sessions, 0, vec![make()], &cancel, DEFAULT_PREVIEW_BYTES).unwrap()[0].pixels[0],
            26
        );
        cancel.cancel();
        assert!(process_chain(&mut sessions, 0, vec![make()], &cancel, DEFAULT_PREVIEW_BYTES).is_err());
    }
    #[test]
    fn process_canvas_meets_columns_and_header() {
        let mut p = Panel::default();
        for (vp, log) in [(720.0, 480.0), (1280.0, 900.0), (1920.0, 1080.0)].into_iter()
            .flat_map(|vp| [(vp, false), (vp, true)]) {
            p.log.shown = log;
        let viewport = PageViewport::new(vp, true);
            let canvas = p.viewer(viewport);
            assert_eq!(canvas.x, viewport.sidebar_width);
            assert_eq!(canvas.x + canvas.w, p.side_rect(vp).x);
            assert_eq!(canvas.y, HEADER_H);
            let bar=p.canvas_layout(viewport).button_bar.unwrap();
            assert_eq!(bar.r.y, canvas.y + canvas.h);
            assert!(canvas.y + canvas.h < p.transport(viewport).y);
            let row = p.transport(viewport);
            let first = row.buttons().next().unwrap().1;
            let last = row.buttons().last().unwrap().1;
            let track = p.timeline(viewport);
            let info = p.progress_panel(viewport);
            assert!(first.x >= canvas.x);
            assert!(last.x + last.w < track.x);
            assert_eq!(track.y + track.h / 2., first.y + first.h / 2.);
            assert!(track.w >= 40.0);
            assert!(track.x + track.w <= canvas.x + canvas.w);
            if log {
                assert_eq!((info.x, info.w), (canvas.x, canvas.w));
                assert!(track.y + 37.0 < info.y);
                assert!(info.y + info.h < Panel::bottom(vp));
            } else {
                assert_eq!(info.h, 0.0, "no log pane until a preview is asked for");
                assert!(track.y + 37.0 < Panel::bottom(vp));
            }
        }
    }
    #[test]
    fn bar_preview_ends_the_bar_and_previews_the_frame() {
        let mut p = populated(registry());
        p.enter();
        p.toggle_enabled(0);
        for (vp, sidebar) in [((1280., 800.), 220.), ((720., 480.), 220.), ((720., 480.), 324.)] {
            let viewport = PageViewport { sidebar_width: sidebar, ..PageViewport::new(vp, true) };
            let c = p.tool_bar(viewport).content();
            let preview = p.preview_button(viewport);
            assert_eq!(preview.x + preview.w, c.x + c.w, "Preview is the bar's last control");
            let looped = p.loop_button(viewport);
            assert!(looped.x + looped.w <= preview.x, "the loop switch sits left of Preview");
            for i in 0..LENGTHS.len() {
                let r = p.length_button(viewport, i);
                // A bar too narrow for the switch drops it (an empty rect).
                let same_row = looped.w > 0. && r.y < looped.y + looped.h && looped.y < r.y + r.h;
                assert!(!same_row || r.x + r.w <= looped.x, "lengths and loop never overlap at {vp:?}");
            }
            assert!(p.click(preview.x + preview.w / 2., preview.y + preview.h / 2., viewport));
            assert_eq!(p.pending_preview.take(), Some((1, "frame")));
        }
    }

    #[test]
    fn preview_buttons_leave_room_to_seek_between_wide_sidebars() {
        let p = populated(registry());
        let viewport = PageViewport {
            sidebar_width: 324., panel_width: 324., ..PageViewport::new((720., 480.), true)
        };
        let row = p.transport(viewport);
        let track = p.timeline(viewport);
        for (_, rect) in row.buttons() {
            assert!(rect.w >= 15. && rect.x + rect.w < track.x);
        }
        assert!(track.w >= 40.);
        assert!(track.x + track.w <= p.side_rect(viewport.size).x);
    }

    #[test]
    fn custom_presets_save_reload_update_delete_and_keep_builtins() {
        let root=std::env::temp_dir().join(format!("abner-preset-panel-{}",std::process::id()));
        let _=std::fs::remove_dir_all(&root);
        let vp=(1280.,900.);
        let click=|panel:&mut Panel,index:usize|{let r=panel.preset_buttons(vp)[index];assert!(panel.click(r.x+r.w/2.,r.y+r.h/2.,PageViewport::new(vp, true)));};
        let choose_first = |panel: &mut Panel| {
            click(panel, 0);
            panel.choose_dropdown_row(1);
        };
        let mut panel=Panel::with_presets(registry(),Some(root.clone()));panel.open=true;panel.added.fill(true);
        panel.settings["strength"]=json!(0.75);
        click(&mut panel,3);assert_eq!(panel.preset_name.as_deref(),Some("Custom 1"));
        panel.text_input(" extended");assert_eq!(panel.preset_name.as_deref(),Some("Custom 1 extended"));
        panel.edit_text(crate::text_edit::Edit::SelectAll);click(&mut panel,0);panel.text_input(" again");
        assert_eq!(panel.preset_name.as_deref(),Some("Custom 1 extended again"));
        panel.key(Key::Backspace);assert_eq!(panel.preset_name.as_deref(),Some("Custom 1 extended agai"));
        panel.edit_text(crate::text_edit::Edit::SelectAll);panel.text_input("Soft restoration");panel.key(Key::Enter);
        assert!(panel.preset_name.is_none());assert_eq!(panel.user_presets.len(),1);
        let file=panel.user_presets.values().next().unwrap().clone();assert!(file.is_file());
        let mut reloaded=Panel::with_presets(registry(),Some(root.clone()));reloaded.open=true;reloaded.added.fill(true);
        assert_eq!(reloaded.settings["strength"],json!(0.5));
        choose_first(&mut reloaded);assert_eq!(reloaded.settings["strength"],json!(0.75));assert!(!reloaded.enabled[0]);
        reloaded.settings["strength"]=json!(0.9);click(&mut reloaded,3);reloaded.key(Key::Enter);
        assert_eq!(reloaded.user_presets.len(),1);assert_eq!(crate::processor_presets::load(&root,"example.buffered").0[0].1.settings["strength"],json!(0.9));
        // A description written into the file by hand survives a save over the preset.
        std::fs::write(&file,std::fs::read_to_string(&file).unwrap().replace("\"settings\"","\"description\": \"Gentle.\",\n  \"settings\"")).unwrap();
        let mut kept=Panel::with_presets(registry(),Some(root.clone()));kept.open=true;kept.added.fill(true);
        choose_first(&mut kept);let field=kept.preset_buttons(vp)[0];kept.cursor=(field.x+field.w/2.,field.y+field.h/2.);
        assert_eq!(kept.preset_tip(vp).map(|t|t.0),Some("Gentle."));
        click(&mut kept,3);assert_eq!(kept.preset_tip(vp),None,"no tooltip over the name being typed");kept.key(Key::Enter);
        assert_eq!(crate::processor_presets::load(&root,"example.buffered").0[0].1.description,"Gentle.");
        assert_eq!(kept.preset_tip(vp).map(|t|t.0),Some("Gentle."));
        kept.cursor=(0.,0.);assert_eq!(kept.preset_tip(vp),None);
        click(&mut reloaded,4);assert!(!file.exists());assert_eq!(reloaded.settings["strength"],json!(0.5));
        reloaded.descriptors[0].presets.push(abner_processor_api::Preset{id:"builtin".into(),name:"Built-in".into(),description:"A quarter strength.".into(),settings:json!({"strength":0.25})});
        choose_first(&mut reloaded);click(&mut reloaded,4);assert_eq!(reloaded.descriptors[0].presets.len(),1);assert!(reloaded.status.contains("Built-in presets cannot"));
        for vp in [(720., 480.), (1280., 800.), (1440., 900.)] {
            let [name, previous, next, save, delete] = reloaded.preset_buttons(vp);
            assert!(name.w > 0.0);
            assert_eq!((previous.w, next.w), (0., 0.));
            for pair in [name, save, delete].windows(2) {
                assert!(pair[0].x + pair[0].w <= pair[1].x);
            }
            assert!(delete.x + delete.w <= vp.0 - 15.0);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

}

/// Whether a binding carries a mask with at least one painted pixel.
pub(crate) fn has_mask(b: &abner_processor_api::SpatialBinding) -> bool {
    b.mask.as_ref().is_some_and(|m| m.iter().any(|&p| p != 0))
}
