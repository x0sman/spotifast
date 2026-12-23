//! Winamp Modern (`.wal` / Wasabi XML) skin parser and software preview compositor.
//!
//! A `.wal` archive is a ZIP containing `skin.xml`, nested `<include>` XML files
//! defining `<elements>` (bitmaps), `<groupdef>` reusable groups, and `<container>`
//! / `<layout>` windows with `<layer>`, `<AnimatedLayer>`, `<button>`, `<togglebutton>`,
//! `<slider>`, `<text>`, and `<vis>` controls.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::wmp::xml;
use super::{Bitmap, Sprite};

/// A parsed Winamp Modern (`.wal`) skin ready for the mini player.
pub struct Wal {
    pub width: u32,
    pub height: u32,
    pub bitmaps: HashMap<String, Arc<Bitmap>>,
    pub nodes: Vec<WalNode>,
    pub screenshot: Option<Bitmap>,
}

#[derive(Clone, Debug)]
pub enum WalNode {
    Layer {
        x: i32,
        y: i32,
        w: Option<u32>,
        h: Option<u32>,
        image: String,
    },
    AnimatedLayer {
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        image: String,
        autoplay: bool,
        speed_ms: u32,
        id: String,
    },
    Button {
        id: String,
        x: i32,
        y: i32,
        w: Option<u32>,
        h: Option<u32>,
        action: String,
        param: String,
        image: Option<String>,
        hover_image: Option<String>,
        down_image: Option<String>,
        active_image: Option<String>,
        tooltip: String,
        toggle: bool,
    },
    Slider {
        id: String,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        action: String,
        thumb: Option<String>,
        hover_thumb: Option<String>,
        down_thumb: Option<String>,
        vertical: bool,
    },
    Text {
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        display: String,
        color: [u8; 3],
        font_size: f32,
        align: TextAlign,
        ticker: bool,
    },
    Vis {
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        band_color: [u8; 3],
        peak_color: [u8; 3],
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug)]
struct BitmapDef {
    file: String,
    crop: Option<(u32, u32, u32, u32)>,
}

#[derive(Clone, Debug)]
enum RawItem {
    GroupRef {
        id: String,
        x: i32,
        y: i32,
        visible: bool,
    },
    Node(WalNode),
}

#[derive(Clone, Debug, Default)]
struct RawGroup {
    background: Option<String>,
    w: Option<u32>,
    h: Option<u32>,
    items: Vec<RawItem>,
}

#[derive(Clone, Debug)]
struct RawLayout {
    id: String,
    container_id: String,
    background: Option<String>,
    w: Option<u32>,
    h: Option<u32>,
    items: Vec<RawItem>,
}

#[derive(Default)]
struct ParseState {
    screenshot: Option<String>,
    bitmap_defs: HashMap<String, BitmapDef>,
    groupdefs: HashMap<String, RawGroup>,
    layouts: Vec<RawLayout>,
    visited: HashSet<String>,
}

/// Normalize an archive path to lowercase forward-slash form without leading `./` or `/`.
pub fn normalize_path(path: &str) -> String {
    let mut s = path.replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./").or_else(|| s.strip_prefix('/')) {
        s = rest.to_string();
    }
    // Collapse any `dir/../` segments.
    let mut parts: Vec<&str> = Vec::new();
    for part in s.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/").to_ascii_lowercase()
}

/// Whether an archive contains a Winamp Modern (`skin.xml`) definition.
pub fn is_modern_skin<'a>(mut names: impl Iterator<Item = &'a str>) -> bool {
    names.any(|name| normalize_path(name).ends_with("skin.xml"))
}

/// Whether an archive entry is useful for a `.wal` skin.
pub fn wanted(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".xml")
        || lower.ends_with(".png")
        || lower.ends_with(".bmp")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".gif")
}

impl Wal {
    /// Parses a `.wal` skin from normalized `(path -> bytes)` archive entries.
    pub fn parse(raw_files: &HashMap<String, Vec<u8>>) -> Option<Self> {
        let files = strip_common_root(raw_files);
        let root_xml = if files.contains_key("skin.xml") {
            "skin.xml".to_string()
        } else {
            files
                .keys()
                .find(|key| key.ends_with("/skin.xml"))
                .cloned()?
        };

        let mut state = ParseState::default();
        parse_xml_file(&files, &root_xml, &mut state);

        // Pick `<container id="main">` + `<layout id="normal">`, falling back gracefully.
        let layout = state
            .layouts
            .iter()
            .find(|l| l.container_id == "main" && l.id == "normal")
            .or_else(|| state.layouts.iter().find(|l| l.id == "normal"))
            .or_else(|| state.layouts.iter().find(|l| l.container_id == "main"))
            .or_else(|| state.layouts.first())?
            .clone();

        // Decode referenced bitmaps on demand.
        let mut decoded_files: HashMap<String, Arc<Bitmap>> = HashMap::new();
        let mut bitmaps: HashMap<String, Arc<Bitmap>> = HashMap::new();
        for (id, def) in &state.bitmap_defs {
            if let Some(bmp) = load_bitmap(&files, &mut decoded_files, def) {
                bitmaps.insert(id.clone(), bmp);
            }
        }

        // Flatten layout items in XML draw order.
        let mut nodes = Vec::new();
        if let Some(bg) = &layout.background {
            nodes.push(WalNode::Layer {
                x: 0,
                y: 0,
                w: layout.w,
                h: layout.h,
                image: bg.clone(),
            });
        }
        let mut group_stack = HashSet::new();
        flatten_items(
            &layout.items,
            0,
            0,
            &state.groupdefs,
            &mut group_stack,
            &mut nodes,
        );

        // Determine layout dimensions.
        let (mut width, mut height) = (layout.w.unwrap_or(0), layout.h.unwrap_or(0));
        if (width == 0 || height == 0)
            && let Some(bg) = layout.background.as_ref().and_then(|id| bitmaps.get(id))
        {
            if width == 0 {
                width = bg.width;
            }
            if height == 0 {
                height = bg.height;
            }
        }
        if width == 0 || height == 0 {
            for node in &nodes {
                let (nx, ny, nw, nh) = node_bounds(node, &bitmaps);
                if nx >= 0 && ny >= 0 && nx < 2000 && ny < 2000 {
                    width = width.max(nx as u32 + nw);
                    height = height.max(ny as u32 + nh);
                }
            }
        }
        if width == 0 || height == 0 {
            return None;
        }
        width = width.min(1600);
        height = height.min(1200);

        // Drop off-screen helper controls (such as HiddenVolume at x=500, y=500)
        // and static `<layer>` elements that duplicate an `<AnimatedLayer>` sprite strip
        // (such as `volumeaniminfo` drawing all 4 rotary knob frames stacked vertically).
        let animated_images: HashSet<String> = nodes
            .iter()
            .filter_map(|node| match node {
                WalNode::AnimatedLayer { image, .. } => Some(image.clone()),
                _ => None,
            })
            .collect();
        nodes.retain(|node| {
            if let WalNode::Layer { image, .. } = node
                && animated_images.contains(image)
            {
                return false;
            }
            let (nx, ny, nw, nh) = node_bounds(node, &bitmaps);
            nx < width as i32
                && ny < height as i32
                && nx + nw as i32 > 0
                && ny + nh as i32 > 0
        });

        // Draw non-interactive background layers & animations first, then interactive
        // buttons, sliders, visualizer, and text on top so opaque full-LCD animations
        // never cover the song ticker, timer, seekbar, or spectrum bars.
        nodes.sort_by_key(|node| match node {
            WalNode::Layer { .. } => 0u8,
            WalNode::AnimatedLayer { id, .. } if id.contains("volume") => 2u8,
            WalNode::AnimatedLayer { .. } => 1u8,
            WalNode::Button { .. } => 2u8,
            WalNode::Slider { .. } => 3u8,
            WalNode::Vis { .. } => 4u8,
            WalNode::Text { .. } => 5u8,
        });

        let screenshot = state
            .screenshot
            .as_deref()
            .and_then(|path| lookup_file(&files, path))
            .and_then(|bytes| Bitmap::decode(bytes));

        Some(Self {
            width,
            height,
            bitmaps,
            nodes,
            screenshot,
        })
    }

    /// Composites the normal layout into an RGBA preview bitmap for Settings cards.
    pub fn preview_bitmap(&self) -> Option<Bitmap> {
        let mut rgba = vec![0u8; (self.width * self.height * 4) as usize];
        for node in &self.nodes {
            match node {
                WalNode::Layer { x, y, w, h, image } => {
                    if let Some(bmp) = self.bitmaps.get(image) {
                        blit(
                            &mut rgba,
                            self.width,
                            self.height,
                            bmp,
                            *x,
                            *y,
                            w.unwrap_or(bmp.width),
                            h.unwrap_or(bmp.height),
                            0,
                            0,
                            bmp.width,
                            bmp.height,
                        );
                    }
                }
                WalNode::AnimatedLayer {
                    x,
                    y,
                    w,
                    h,
                    image,
                    autoplay,
                    ..
                } => {
                    if *autoplay
                        && let Some(bmp) = self.bitmaps.get(image)
                    {
                        let sw = (*w).min(bmp.width);
                        let sh = (*h).min(bmp.height);
                        blit(
                            &mut rgba,
                            self.width,
                            self.height,
                            bmp,
                            *x,
                            *y,
                            sw,
                            sh,
                            0,
                            0,
                            sw,
                            sh,
                        );
                    }
                }
                WalNode::Button {
                    x, y, w, h, image, ..
                } => {
                    if let Some(bmp) = image.as_ref().and_then(|id| self.bitmaps.get(id)) {
                        blit(
                            &mut rgba,
                            self.width,
                            self.height,
                            bmp,
                            *x,
                            *y,
                            w.unwrap_or(bmp.width),
                            h.unwrap_or(bmp.height),
                            0,
                            0,
                            bmp.width,
                            bmp.height,
                        );
                    }
                }
                WalNode::Slider {
                    x,
                    y,
                    w,
                    h,
                    thumb,
                    vertical,
                    ..
                } => {
                    if let Some(bmp) = thumb.as_ref().and_then(|id| self.bitmaps.get(id)) {
                        let (tx, ty) = if *vertical {
                            (*x, *y + ((*h).saturating_sub(bmp.height) * 4 / 10) as i32)
                        } else {
                            (*x + ((*w).saturating_sub(bmp.width) * 4 / 10) as i32, *y)
                        };
                        blit(
                            &mut rgba,
                            self.width,
                            self.height,
                            bmp,
                            tx,
                            ty,
                            bmp.width,
                            bmp.height,
                            0,
                            0,
                            bmp.width,
                            bmp.height,
                        );
                    }
                }
                WalNode::Text { .. } | WalNode::Vis { .. } => {}
            }
        }
        let solid = rgba.chunks_exact(4).filter(|px| px[3] > 16).count();
        if solid * 50 >= (self.width * self.height) as usize {
            Some(Bitmap {
                width: self.width,
                height: self.height,
                rgba,
            })
        } else {
            self.screenshot.clone()
        }
    }
}

fn strip_common_root(raw: &HashMap<String, Vec<u8>>) -> HashMap<String, Vec<u8>> {
    let mut normalized: HashMap<String, Vec<u8>> = HashMap::with_capacity(raw.len());
    for (k, v) in raw {
        normalized.insert(normalize_path(k), v.clone());
    }
    if normalized.contains_key("skin.xml") {
        return normalized;
    }
    let Some(skin_path) = normalized
        .keys()
        .find(|k| k.ends_with("/skin.xml"))
        .cloned()
    else {
        return normalized;
    };
    let prefix = skin_path
        .strip_suffix("skin.xml")
        .unwrap_or_default()
        .to_string();
    let mut stripped = HashMap::with_capacity(normalized.len());
    for (k, v) in normalized {
        let key = k.strip_prefix(&prefix).unwrap_or(&k).to_string();
        stripped.insert(key, v);
    }
    stripped
}

fn lookup_file<'a>(files: &'a HashMap<String, Vec<u8>>, path: &str) -> Option<&'a [u8]> {
    let norm = normalize_path(path);
    if let Some(bytes) = files.get(&norm) {
        return Some(bytes.as_slice());
    }
    // Fallback: suffix match if a skin wrote `player/bg.png` vs `bg.png`.
    files
        .iter()
        .find(|(k, _)| k.ends_with(&format!("/{norm}")))
        .map(|(_, v)| v.as_slice())
}

fn resolve_include(files: &HashMap<String, Vec<u8>>, current_file: &str, target: &str) -> Option<String> {
    let target_norm = normalize_path(target);
    if let Some((dir, _)) = current_file.rsplit_once('/') {
        let rel = normalize_path(&format!("{dir}/{target}"));
        if files.contains_key(&rel) {
            return Some(rel);
        }
    }
    if files.contains_key(&target_norm) {
        return Some(target_norm);
    }
    files
        .keys()
        .find(|k| k.ends_with(&format!("/{target_norm}")))
        .cloned()
}

fn load_bitmap(
    files: &HashMap<String, Vec<u8>>,
    cache: &mut HashMap<String, Arc<Bitmap>>,
    def: &BitmapDef,
) -> Option<Arc<Bitmap>> {
    let key = normalize_path(&def.file);
    let full = if let Some(bmp) = cache.get(&key) {
        Arc::clone(bmp)
    } else {
        let bytes = lookup_file(files, &def.file)?;
        let bmp = Arc::new(Bitmap::decode(bytes)?);
        cache.insert(key, Arc::clone(&bmp));
        bmp
    };
    match def.crop {
        Some((x, y, w, h)) if w > 0 && h > 0 => full
            .crop(Sprite {
                sheet: super::Sheet::Main,
                x,
                y,
                width: w,
                height: h,
            })
            .map(Arc::new),
        _ => Some(full),
    }
}

fn attrs_map(node: &xml::Node) -> HashMap<String, String> {
    let mut map = HashMap::with_capacity(node.attrs.len());
    for (key, val) in &node.attrs {
        map.insert(key.clone(), val.clone());
    }
    map
}

fn attr_i32(attrs: &HashMap<String, String>, key: &str) -> i32 {
    attrs
        .get(key)
        .and_then(|v| v.trim().parse::<i32>().ok())
        .unwrap_or(0)
}

fn attr_u32(attrs: &HashMap<String, String>, key: &str) -> Option<u32> {
    attrs
        .get(key)
        .and_then(|v| v.trim().parse::<i32>().ok())
        .filter(|&v| v > 0)
        .map(|v| v as u32)
}

fn attr_id(attrs: &HashMap<String, String>, key: &str) -> Option<String> {
    attrs
        .get(key)
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty())
}

fn parse_rgb(s: Option<&String>, default: [u8; 3]) -> [u8; 3] {
    let Some(s) = s else {
        return default;
    };
    let parts: Vec<u8> = s
        .split(',')
        .filter_map(|p| p.trim().parse::<u8>().ok())
        .collect();
    if parts.len() >= 3 {
        [parts[0], parts[1], parts[2]]
    } else {
        default
    }
}

fn parse_xml_file(files: &HashMap<String, Vec<u8>>, path: &str, state: &mut ParseState) {
    if !state.visited.insert(path.to_string()) {
        return;
    }
    let Some(bytes) = files.get(path) else {
        return;
    };
    let text = String::from_utf8_lossy(bytes);
    // Extract `<screenshot>path</screenshot>` if present (xml::Node drops text nodes).
    if state.screenshot.is_none()
        && let Some(start) = text.to_ascii_lowercase().find("<screenshot>")
    {
        let after = &text[start + "<screenshot>".len()..];
        if let Some(end) = after.to_ascii_lowercase().find("</screenshot>") {
            let s = after[..end].trim();
            if !s.is_empty() {
                state.screenshot = Some(s.to_string());
            }
        }
    }
    let root = xml::parse(&text);
    walk_xml(files, path, &root, None, state);
}

fn walk_xml(
    files: &HashMap<String, Vec<u8>>,
    path: &str,
    node: &xml::Node,
    container_id: Option<&str>,
    state: &mut ParseState,
) {
    let attrs = attrs_map(node);
    match node.name.as_str() {
        "include" => {
            if let Some(file) = attrs.get("file")
                && let Some(resolved) = resolve_include(files, path, file)
            {
                parse_xml_file(files, &resolved, state);
            }
            return;
        }
        "bitmap" => {
            register_bitmap(&attrs, state);
            return;
        }
        "container" => {
            let cid = attr_id(&attrs, "id");
            for child in &node.children {
                walk_xml(files, path, child, cid.as_deref(), state);
            }
            return;
        }
        "layout" => {
            let mut items = Vec::new();
            collect_items(files, path, &node.children, state, &mut items);
            state.layouts.push(RawLayout {
                id: attr_id(&attrs, "id").unwrap_or_else(|| "normal".into()),
                container_id: container_id.unwrap_or_default().to_string(),
                background: attr_id(&attrs, "background"),
                w: attr_u32(&attrs, "w"),
                h: attr_u32(&attrs, "h"),
                items,
            });
            return;
        }
        "groupdef" => {
            if let Some(id) = attr_id(&attrs, "id") {
                let mut items = Vec::new();
                collect_items(files, path, &node.children, state, &mut items);
                state.groupdefs.insert(
                    id,
                    RawGroup {
                        background: attr_id(&attrs, "background"),
                        w: attr_u32(&attrs, "w"),
                        h: attr_u32(&attrs, "h"),
                        items,
                    },
                );
            }
            return;
        }
        _ => {}
    }
    for child in &node.children {
        walk_xml(files, path, child, container_id, state);
    }
}

fn collect_items(
    files: &HashMap<String, Vec<u8>>,
    path: &str,
    children: &[xml::Node],
    state: &mut ParseState,
    out: &mut Vec<RawItem>,
) {
    for child in children {
        let attrs = attrs_map(child);
        if child.name == "include" {
            if let Some(file) = attrs.get("file")
                && let Some(resolved) = resolve_include(files, path, file)
            {
                parse_xml_file(files, &resolved, state);
            }
        } else if let Some(item) = parse_item(&child.name, &attrs) {
            out.push(item);
        } else {
            collect_items(files, path, &child.children, state, out);
        }
    }
}

fn register_bitmap(attrs: &HashMap<String, String>, state: &mut ParseState) {
    let (Some(id), Some(file)) = (attr_id(attrs, "id"), attrs.get("file")) else {
        return;
    };
    let crop = match (attr_u32(attrs, "w"), attr_u32(attrs, "h")) {
        (Some(w), Some(h)) => Some((
            attr_i32(attrs, "x").max(0) as u32,
            attr_i32(attrs, "y").max(0) as u32,
            w,
            h,
        )),
        _ => None,
    };
    state.bitmap_defs.insert(
        id,
        BitmapDef {
            file: file.trim().to_string(),
            crop,
        },
    );
}

fn parse_item(tag: &str, attrs: &HashMap<String, String>) -> Option<RawItem> {
    if attrs.get("visible").is_some_and(|v| v.trim() == "0") {
        return None;
    }
    let x = attr_i32(attrs, "x");
    let y = attr_i32(attrs, "y");
    match tag {
        "group" => {
            let id = attr_id(attrs, "id")?;
            let visible = !attrs.get("visible").is_some_and(|v| v.trim() == "0");
            Some(RawItem::GroupRef { id, x, y, visible })
        }
        "layer" => {
            let id = attr_id(attrs, "id").unwrap_or_default();
            if id.contains("popup") {
                return None;
            }
            let image = attr_id(attrs, "image")?;
            Some(RawItem::Node(WalNode::Layer {
                x,
                y,
                w: attr_u32(attrs, "w"),
                h: attr_u32(attrs, "h"),
                image,
            }))
        }
        "animatedlayer" => {
            let image = attr_id(attrs, "image")?;
            let w = attr_u32(attrs, "w").unwrap_or(0);
            let h = attr_u32(attrs, "h").unwrap_or(0);
            let autoplay = attrs.get("autoplay").is_some_and(|v| v.trim() == "1");
            let speed_ms = attr_u32(attrs, "speed").unwrap_or(100).max(20);
            let id = attr_id(attrs, "id").unwrap_or_default();
            Some(RawItem::Node(WalNode::AnimatedLayer {
                x,
                y,
                w,
                h,
                image,
                autoplay,
                speed_ms,
                id,
            }))
        }
        "button" | "togglebutton" => {
            let id = attr_id(attrs, "id").unwrap_or_default();
            let action = attrs
                .get("action")
                .map(|s| s.trim().to_ascii_uppercase())
                .unwrap_or_default();
            let param = attrs.get("param").cloned().unwrap_or_default();
            let image = attr_id(attrs, "image");
            let hover_image = attr_id(attrs, "hoverimage");
            let down_image = attr_id(attrs, "downimage");
            let active_image = attr_id(attrs, "activeimage");
            let tooltip = attrs.get("tooltip").cloned().unwrap_or_default();
            Some(RawItem::Node(WalNode::Button {
                id,
                x,
                y,
                w: attr_u32(attrs, "w"),
                h: attr_u32(attrs, "h"),
                action,
                param,
                image,
                hover_image,
                down_image,
                active_image,
                tooltip,
                toggle: tag == "togglebutton",
            }))
        }
        "slider" => {
            let id = attr_id(attrs, "id").unwrap_or_default();
            let action = attrs
                .get("action")
                .map(|s| s.trim().to_ascii_uppercase())
                .unwrap_or_default();
            let w = attr_u32(attrs, "w").unwrap_or(60);
            let h = attr_u32(attrs, "h").unwrap_or(12);
            let vertical = attrs
                .get("orientation")
                .is_some_and(|v| v.eq_ignore_ascii_case("vertical"))
                || h > w * 2;
            Some(RawItem::Node(WalNode::Slider {
                id,
                x,
                y,
                w,
                h,
                action,
                thumb: attr_id(attrs, "thumb"),
                hover_thumb: attr_id(attrs, "hoverthumb"),
                down_thumb: attr_id(attrs, "downthumb"),
                vertical,
            }))
        }
        "text" => {
            let display = attrs
                .get("display")
                .map(|s| s.trim().to_ascii_lowercase())
                .unwrap_or_default();
            let id = attr_id(attrs, "id").unwrap_or_default();
            let w = attr_u32(attrs, "w").unwrap_or(0);
            let h = attr_u32(attrs, "h").unwrap_or(0);
            if w == 0 || h == 0 {
                return None;
            }
            let effective_display = if !display.is_empty() {
                display
            } else if id.contains("bitrate") {
                "songbitrate".into()
            } else if id.contains("freq") || id.contains("sample") {
                "songsamplerate".into()
            } else {
                String::new()
            };
            if effective_display.is_empty() {
                return None;
            }
            let color = parse_rgb(attrs.get("color"), [220, 220, 220]);
            let font_size = attrs
                .get("fontsize")
                .and_then(|v| v.trim().parse::<f32>().ok())
                .unwrap_or(12.0)
                .clamp(8.0, 28.0);
            let align = match attrs
                .get("align")
                .map(|s| s.trim().to_ascii_lowercase())
                .as_deref()
            {
                Some("center") => TextAlign::Center,
                Some("right") => TextAlign::Right,
                _ => TextAlign::Left,
            };
            let ticker = attrs.get("ticker").is_some_and(|v| v.trim() == "1");
            Some(RawItem::Node(WalNode::Text {
                x,
                y,
                w,
                h,
                display: effective_display,
                color,
                font_size,
                align,
                ticker,
            }))
        }
        "vis" => {
            let w = attr_u32(attrs, "w").unwrap_or(72);
            let h = attr_u32(attrs, "h").unwrap_or(20);
            let band_color = parse_rgb(attrs.get("colorband1"), [0x1e, 0xd7, 0x60]);
            let peak_color = parse_rgb(attrs.get("colorbandpeak"), band_color);
            Some(RawItem::Node(WalNode::Vis {
                x,
                y,
                w,
                h,
                band_color,
                peak_color,
            }))
        }
        _ => None,
    }
}

fn flatten_items(
    items: &[RawItem],
    ox: i32,
    oy: i32,
    groupdefs: &HashMap<String, RawGroup>,
    stack: &mut HashSet<String>,
    out: &mut Vec<WalNode>,
) {
    for item in items {
        match item {
            RawItem::GroupRef { id, x, y, visible } => {
                if !*visible || !stack.insert(id.clone()) {
                    continue;
                }
                // Skip tucked-away EQ drawers that sit behind the main deck.
                if id.ends_with(".eq") || id == "eq" || id.contains("equalizer") {
                    stack.remove(id);
                    continue;
                }
                if let Some(group) = groupdefs.get(id) {
                    let gx = ox + *x;
                    let gy = oy + *y;
                    if let Some(bg) = &group.background {
                        out.push(WalNode::Layer {
                            x: gx,
                            y: gy,
                            w: group.w,
                            h: group.h,
                            image: bg.clone(),
                        });
                    }
                    flatten_items(&group.items, gx, gy, groupdefs, stack, out);
                }
                stack.remove(id);
            }
            RawItem::Node(node) => {
                let mut shifted = node.clone();
                match &mut shifted {
                    WalNode::Layer { x, y, .. }
                    | WalNode::AnimatedLayer { x, y, .. }
                    | WalNode::Button { x, y, .. }
                    | WalNode::Slider { x, y, .. }
                    | WalNode::Text { x, y, .. }
                    | WalNode::Vis { x, y, .. } => {
                        *x += ox;
                        *y += oy;
                    }
                }
                out.push(shifted);
            }
        }
    }
}

fn node_bounds(node: &WalNode, bitmaps: &HashMap<String, Arc<Bitmap>>) -> (i32, i32, u32, u32) {
    match node {
        WalNode::Layer { x, y, w, h, image } => {
            let bmp = bitmaps.get(image);
            let bw = w.unwrap_or_else(|| bmp.map_or(0, |b| b.width));
            let bh = h.unwrap_or_else(|| bmp.map_or(0, |b| b.height));
            (*x, *y, bw, bh)
        }
        WalNode::AnimatedLayer { x, y, w, h, image, .. } => {
            let bmp = bitmaps.get(image);
            let bw = if *w > 0 { *w } else { bmp.map_or(0, |b| b.width) };
            let bh = if *h > 0 { *h } else { bmp.map_or(0, |b| b.height) };
            (*x, *y, bw, bh)
        }
        WalNode::Button { x, y, w, h, image, .. } => {
            let bmp = image.as_ref().and_then(|id| bitmaps.get(id));
            let bw = w.unwrap_or_else(|| bmp.map_or(16, |b| b.width));
            let bh = h.unwrap_or_else(|| bmp.map_or(16, |b| b.height));
            (*x, *y, bw, bh)
        }
        WalNode::Slider { x, y, w, h, .. }
        | WalNode::Text { x, y, w, h, .. }
        | WalNode::Vis { x, y, w, h, .. } => (*x, *y, *w, *h),
    }
}

#[allow(clippy::too_many_arguments)]
fn blit(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    src: &Bitmap,
    dx: i32,
    dy: i32,
    dw: u32,
    dh: u32,
    sx0: u32,
    sy0: u32,
    sw: u32,
    sh: u32,
) {
    let copy_w = dw.min(sw).min(src.width.saturating_sub(sx0));
    let copy_h = dh.min(sh).min(src.height.saturating_sub(sy0));
    for row in 0..copy_h {
        let ty = dy + row as i32;
        if ty < 0 || ty >= dst_h as i32 {
            continue;
        }
        for col in 0..copy_w {
            let tx = dx + col as i32;
            if tx < 0 || tx >= dst_w as i32 {
                continue;
            }
            let si = 4 * ((sy0 + row) * src.width + (sx0 + col)) as usize;
            let sa = src.rgba[si + 3] as u32;
            if sa == 0 {
                continue;
            }
            let di = 4 * (ty as u32 * dst_w + tx as u32) as usize;
            if sa == 255 {
                dst[di..di + 4].copy_from_slice(&src.rgba[si..si + 4]);
            } else {
                let da = dst[di + 3] as u32;
                let inv = 255 - sa;
                let out_a = sa + (da * inv) / 255;
                if out_a > 0 {
                    for c in 0..3 {
                        let s = src.rgba[si + c] as u32;
                        let d = dst[di + c] as u32;
                        dst[di + c] = ((s * sa + d * da * inv / 255) / out_a) as u8;
                    }
                    dst[di + 3] = out_a as u8;
                }
            }
        }
    }
}
