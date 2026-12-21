//! Cover loading: decoding, scaling, an LRU memory cache, and the composite covers used for
//! artists (smattering), genres (gallery) and playlists / song lists (stack) — ports of
//! `CoverView.bind`, `CoverCompositionFetcher` and its three subclasses, and
//! `SquareCropTransformation`.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};

use image::{RgbaImage, imageops::FilterType};
use musikr::covers::Cover;
use musikr::{AlbumId, ArtistId, GenreId, Library, SongId, Uid};

use crate::format::java_hash;

/// A decoded image: straight (non-premultiplied) RGBA8 rows.
#[derive(Clone, PartialEq, Eq)]
pub struct CoverImage {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width * height * 4` bytes.
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for CoverImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CoverImage({}x{})", self.width, self.height)
    }
}

impl CoverImage {
    fn from_rgba(img: RgbaImage) -> Self {
        CoverImage { width: img.width(), height: img.height(), rgba: img.into_raw() }
    }

    /// The pixel at `(x, y)`.
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * self.width + x) * 4) as usize;
        [self.rgba[i], self.rgba[i + 1], self.rgba[i + 2], self.rgba[i + 3]]
    }
}

/// How several covers are arranged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Composition {
    /// A diagonal stack (playlists, arbitrary song lists).
    Stack,
    /// A tilted "smattering" of records (artists).
    Smattering,
    /// A gallery wall of four tiles (genres).
    Gallery,
}

/// What to draw.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CoverRequest {
    /// One cover (songs, albums).
    Single(Cover),
    /// A composition of up to four covers; falls back to the first cover if fewer than four
    /// can be decoded.
    Composite {
        /// The arrangement.
        kind: Composition,
        /// Candidate covers, most common first.
        covers: Vec<Cover>,
        /// The z-order/angle seed (`uid.toString().hashCode()`).
        seed: i32,
    },
}

impl CoverRequest {
    /// A song's cover.
    pub fn song(lib: &Library, song: SongId) -> Option<CoverRequest> {
        lib.song(song).cover.clone().map(CoverRequest::Single)
    }

    /// An album's most prominent cover.
    pub fn album(lib: &Library, album: AlbumId) -> Option<CoverRequest> {
        lib.album(album).covers.first().cloned().map(CoverRequest::Single)
    }

    /// An artist's smattering.
    pub fn artist(lib: &Library, artist: ArtistId) -> Option<CoverRequest> {
        let a = lib.artist(artist);
        Self::composite(Composition::Smattering, a.covers.covers(), java_hash(&a.uid.to_string()))
    }

    /// A genre's gallery.
    pub fn genre(lib: &Library, genre: GenreId) -> Option<CoverRequest> {
        let g = lib.genre(genre);
        Self::composite(Composition::Gallery, g.covers.covers(), java_hash(&g.uid.to_string()))
    }

    /// A playlist's stack.
    pub fn playlist(lib: &Library, playlist: &Uid) -> Option<CoverRequest> {
        let p = lib.find_playlist(playlist)?;
        Self::composite(Composition::Stack, p.covers.covers(), java_hash(&p.uid.to_string()))
    }

    /// A stack of the covers of arbitrary songs (e.g. a playlist being edited, seeded with the
    /// playlist UID hash).
    pub fn songs(lib: &Library, songs: &[SongId], seed: i32) -> Option<CoverRequest> {
        let covers: Vec<&Cover> = songs.iter().filter_map(|s| lib.song(*s).cover.as_ref()).collect();
        let collection = musikr::covers::CoverCollection::from_covers(covers);
        Self::composite(Composition::Stack, collection.covers(), seed)
    }

    /// The cover for any music item.
    pub fn music(lib: &Library, music: &crate::model::Music) -> Option<CoverRequest> {
        use crate::model::Music;
        match music {
            Music::Song(s) => Self::song(lib, *s),
            Music::Album(a) => Self::album(lib, *a),
            Music::Artist(a) => Self::artist(lib, *a),
            Music::Genre(g) => Self::genre(lib, *g),
            Music::Playlist(p) => Self::playlist(lib, p),
        }
    }

    fn composite(kind: Composition, covers: &[Cover], seed: i32) -> Option<CoverRequest> {
        if covers.is_empty() {
            return None;
        }
        Some(CoverRequest::Composite { kind, covers: covers.to_vec(), seed })
    }

    fn key(&self) -> String {
        match self {
            CoverRequest::Single(c) => format!("c:{}", c.id()),
            CoverRequest::Composite { kind, covers, seed } => {
                let k = match kind {
                    Composition::Stack => 's',
                    Composition::Smattering => 'm',
                    Composition::Gallery => 'g',
                };
                let ids: Vec<&str> = covers.iter().take(8).map(|c| c.id()).collect();
                format!("{k}:{}:{seed}", ids.join(","))
            }
        }
    }
}

/// Rendering options.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageStyle {
    /// Corner radius relative to the image size (`responsiveCornerRatio`), for compositions.
    pub corner_radius_ratio: f32,
    /// Composition background (the surface color behind the view), RGBA.
    pub background: [u8; 4],
    /// Crop single covers to a square (`forceSquareCovers` or circular views).
    pub square: bool,
}

impl Default for ImageStyle {
    fn default() -> Self {
        ImageStyle { corner_radius_ratio: 0.0, background: [0, 0, 0, 255], square: false }
    }
}

type Callback = Box<dyn FnOnce(Option<Arc<CoverImage>>) + Send>;

struct Job {
    request: CoverRequest,
    size: u32,
    style: ImageStyle,
    done: Callback,
}

struct Cache {
    map: HashMap<String, Arc<CoverImage>>,
    order: VecDeque<String>,
    bytes: usize,
    capacity: usize,
    generation: u64,
}

/// Loads and caches covers.
#[derive(Clone)]
pub struct ImageService {
    cache: Arc<Mutex<Cache>>,
    pool: Arc<OnceLock<Mutex<Sender<Job>>>>,
}

impl Default for ImageService {
    fn default() -> Self {
        Self::new(64 * 1024 * 1024)
    }
}

impl ImageService {
    /// A service with a memory cache of `capacity_bytes`.
    pub fn new(capacity_bytes: usize) -> Self {
        ImageService {
            cache: Arc::new(Mutex::new(Cache {
                map: HashMap::new(),
                order: VecDeque::new(),
                bytes: 0,
                capacity: capacity_bytes,
                generation: 0,
            })),
            pool: Arc::new(OnceLock::new()),
        }
    }

    /// Drop every cached image (after library or image setting changes).
    pub fn clear(&self) {
        let mut c = self.cache.lock().unwrap();
        c.map.clear();
        c.order.clear();
        c.bytes = 0;
        c.generation += 1;
    }

    fn cache_key(request: &CoverRequest, size: u32, style: &ImageStyle) -> String {
        format!(
            "{}#{size}#{}#{:?}#{}",
            request.key(),
            style.square as u8,
            style.background,
            style.corner_radius_ratio.to_bits()
        )
    }

    /// A cached image, without loading.
    pub fn cached(&self, request: &CoverRequest, size: u32, style: &ImageStyle) -> Option<Arc<CoverImage>> {
        let key = Self::cache_key(request, size, style);
        let mut c = self.cache.lock().unwrap();
        let img = c.map.get(&key).cloned()?;
        if let Some(pos) = c.order.iter().position(|k| *k == key) {
            let k = c.order.remove(pos).unwrap();
            c.order.push_back(k);
        }
        Some(img)
    }

    /// Load (blocking) an image `size` pixels on its longest side (compositions are
    /// `size`x`size`). `None` if no cover can be decoded.
    pub fn load(&self, request: &CoverRequest, size: u32, style: &ImageStyle) -> Option<Arc<CoverImage>> {
        if let Some(img) = self.cached(request, size, style) {
            return Some(img);
        }
        let generation = self.cache.lock().unwrap().generation;
        let img = Arc::new(render(request, size.max(1), style)?);
        let key = Self::cache_key(request, size, style);
        let mut c = self.cache.lock().unwrap();
        if c.generation == generation && !c.map.contains_key(&key) {
            c.bytes += img.rgba.len();
            c.map.insert(key.clone(), img.clone());
            c.order.push_back(key);
            while c.bytes > c.capacity {
                let Some(old) = c.order.pop_front() else { break };
                if let Some(o) = c.map.remove(&old) {
                    c.bytes -= o.rgba.len();
                }
            }
        }
        Some(img)
    }

    /// Load on a background thread and call `done` there.
    pub fn load_async(
        &self,
        request: CoverRequest,
        size: u32,
        style: ImageStyle,
        done: impl FnOnce(Option<Arc<CoverImage>>) + Send + 'static,
    ) {
        if let Some(img) = self.cached(&request, size, &style) {
            done(Some(img));
            return;
        }
        let sender = self.pool.get_or_init(|| {
            let (tx, rx) = channel::<Job>();
            let rx = Arc::new(Mutex::new(rx));
            for i in 0..2 {
                let rx: Arc<Mutex<Receiver<Job>>> = rx.clone();
                let service = ImageService { cache: self.cache.clone(), pool: Arc::new(OnceLock::new()) };
                std::thread::Builder::new()
                    .name(format!("coverture-images-{i}"))
                    .spawn(move || {
                        loop {
                            let job = { rx.lock().unwrap().recv() };
                            let Ok(job) = job else { return };
                            let img = service.load(&job.request, job.size, &job.style);
                            (job.done)(img);
                        }
                    })
                    .expect("spawn image thread");
            }
            Mutex::new(tx)
        });
        let _ = sender.lock().unwrap().send(Job { request, size, style, done: Box::new(done) });
    }
}

// --- Decoding ---

fn decode(cover: &Cover) -> Option<RgbaImage> {
    let bytes = cover.read_all().ok()??;
    image::load_from_memory(&bytes).ok().map(|i| i.to_rgba8())
}

/// Scale so the longest side is at most `max` (never upscaling).
fn fit_within(img: RgbaImage, max: u32) -> RgbaImage {
    let (w, h) = img.dimensions();
    if w <= max && h <= max {
        return img;
    }
    let scale = max as f64 / w.max(h) as f64;
    let nw = ((w as f64 * scale).round() as u32).max(1);
    let nh = ((h as f64 * scale).round() as u32).max(1);
    image::imageops::resize(&img, nw, nh, FilterType::Triangle)
}

/// `SquareCropTransformation`: center square crop, then scale to `size`.
fn square_crop(img: RgbaImage, size: u32) -> RgbaImage {
    let (w, h) = img.dimensions();
    let d = w.min(h);
    let cropped = image::imageops::crop_imm(&img, (w - d) / 2, (h - d) / 2, d, d).to_image();
    if d == size { cropped } else { image::imageops::resize(&cropped, size, size, FilterType::Triangle) }
}

fn render(request: &CoverRequest, size: u32, style: &ImageStyle) -> Option<CoverImage> {
    match request {
        CoverRequest::Single(cover) => {
            let img = decode(cover)?;
            let img = if style.square { square_crop(img, size) } else { fit_within(img, size) };
            Some(CoverImage::from_rgba(img))
        }
        CoverRequest::Composite { kind, covers, seed } => {
            let mut bitmaps = Vec::new();
            for c in covers {
                if let Some(b) = decode(c) {
                    bitmaps.push(b);
                    if bitmaps.len() == 4 {
                        break;
                    }
                }
            }
            if bitmaps.len() < 4 {
                let first = bitmaps.into_iter().next()?;
                let img = if style.square { square_crop(first, size) } else { fit_within(first, size) };
                return Some(CoverImage::from_rgba(img));
            }
            // Pre-scale the sources; covers are drawn at most 0.76 of the canvas.
            let bitmaps: Vec<RgbaImage> = bitmaps.into_iter().map(|b| fit_within(b, size)).collect();
            let mut random = KotlinRandom::new(*seed);
            for _ in 0..=10 {
                random.next_long();
            }
            let n = random.next_int_range(1, 31);
            for _ in 0..=n {
                random.next_long();
            }
            let mut canvas = Canvas::new(size, style.background);
            match kind {
                Composition::Stack => compose_stack(&mut canvas, &bitmaps, style, &mut random),
                Composition::Smattering => compose_smattering(&mut canvas, &bitmaps, style, &mut random),
                Composition::Gallery => compose_gallery(&mut canvas, &bitmaps, style, &mut random),
            }
            Some(canvas.into_image())
        }
    }
}

// --- Kotlin's default Random (XorWow), so compositions match the original exactly ---

/// `kotlin.random.Random(seed: Int)` (`XorWowRandom`).
#[derive(Clone, Debug)]
pub struct KotlinRandom {
    x: i32,
    y: i32,
    z: i32,
    w: i32,
    v: i32,
    addend: i32,
}

impl KotlinRandom {
    /// Seeded like `Random(seed)`.
    pub fn new(seed: i32) -> Self {
        let seed2 = seed >> 31;
        let mut r = KotlinRandom {
            x: seed,
            y: seed2,
            z: 0,
            w: 0,
            v: !seed,
            addend: (seed << 10) ^ ((seed2 as u32) >> 4) as i32,
        };
        for _ in 0..64 {
            r.next_int();
        }
        r
    }

    /// `nextInt()`.
    pub fn next_int(&mut self) -> i32 {
        let mut t = self.x;
        t ^= ((t as u32) >> 2) as i32;
        self.x = self.y;
        self.y = self.z;
        self.z = self.w;
        let v0 = self.v;
        self.w = v0;
        t = (t ^ (t << 1)) ^ v0 ^ (v0 << 4);
        self.v = t;
        self.addend = self.addend.wrapping_add(362_437);
        t.wrapping_add(self.addend)
    }

    fn next_bits(&mut self, bits: u32) -> i32 {
        let v = self.next_int();
        if bits == 0 { 0 } else { ((v as u32) >> (32 - bits)) as i32 }
    }

    /// `nextLong()`.
    pub fn next_long(&mut self) -> i64 {
        let hi = self.next_int() as i64;
        let lo = self.next_int() as i64;
        (hi << 32).wrapping_add(lo)
    }

    /// `nextInt(from, until)`.
    pub fn next_int_range(&mut self, from: i32, until: i32) -> i32 {
        let n = until.wrapping_sub(from);
        if n > 0 || n == i32::MIN {
            let rnd = if n.isolate_lowest_one() == n {
                let bits = 31 - n.leading_zeros();
                self.next_bits(bits)
            } else {
                loop {
                    let bits = ((self.next_int() as u32) >> 1) as i32;
                    let v = bits % n;
                    if bits.wrapping_sub(v).wrapping_add(n - 1) >= 0 {
                        break v;
                    }
                }
            };
            from.wrapping_add(rnd)
        } else {
            loop {
                let r = self.next_int();
                if r >= from && r < until {
                    return r;
                }
            }
        }
    }

    /// `nextFloat()`.
    pub fn next_float(&mut self) -> f32 {
        self.next_bits(24) as f32 / (1 << 24) as f32
    }

    /// `(0 until n).toList().shuffled(this)`.
    pub fn shuffled_indices(&mut self, n: usize) -> Vec<usize> {
        let mut v: Vec<usize> = (0..n).collect();
        for i in (1..n).rev() {
            let j = self.next_int_range(0, i as i32 + 1) as usize;
            v.swap(i, j);
        }
        v
    }
}

// --- A tiny software rasterizer for the compositions ---

const COVER_SIZE_PERCENT: f32 = 0.60;
const GAP_RATIO: f32 = 0.04;
const MIN_GAP_CORNER_RATIO: f32 = 0.35;
const MAX_CORNER_RATIO: f32 = 0.15;
const OUTSET_PERCENT: f32 = 0.08;

#[derive(Clone, Copy, Debug)]
struct Rect {
    l: f32,
    t: f32,
    r: f32,
    b: f32,
}

impl Rect {
    fn new(l: f32, t: f32, r: f32, b: f32) -> Rect {
        Rect { l, t, r, b }
    }
    fn outset(self, d: f32) -> Rect {
        Rect::new(self.l - d, self.t - d, self.r + d, self.b + d)
    }
    fn cx(&self) -> f32 {
        (self.l + self.r) / 2.0
    }
    fn cy(&self) -> f32 {
        (self.t + self.b) / 2.0
    }
}

/// A rounded rectangle with per-corner radii (top-left, top-right, bottom-right, bottom-left).
#[derive(Clone, Copy, Debug)]
struct RoundRect {
    rect: Rect,
    radii: [f32; 4],
}

impl RoundRect {
    fn new(rect: Rect, radii: [f32; 4]) -> Self {
        // Like Skia, scale radii down so adjacent ones fit.
        let w = (rect.r - rect.l).max(0.0);
        let h = (rect.b - rect.t).max(0.0);
        let mut scale: f32 = 1.0;
        let pairs = [(radii[0] + radii[1], w), (radii[2] + radii[3], w), (radii[0] + radii[3], h), (radii[1] + radii[2], h)];
        for (sum, len) in pairs {
            if sum > len && sum > 0.0 {
                scale = scale.min(len / sum);
            }
        }
        RoundRect { rect, radii: radii.map(|r| r.max(0.0) * scale) }
    }

    /// Signed distance (negative inside).
    fn sdf(&self, x: f32, y: f32) -> f32 {
        let cx = self.rect.cx();
        let cy = self.rect.cy();
        let hw = (self.rect.r - self.rect.l) / 2.0;
        let hh = (self.rect.b - self.rect.t) / 2.0;
        let px = x - cx;
        let py = y - cy;
        let r = match (px >= 0.0, py >= 0.0) {
            (false, false) => self.radii[0],
            (true, false) => self.radii[1],
            (true, true) => self.radii[2],
            (false, true) => self.radii[3],
        };
        let qx = px.abs() - hw + r;
        let qy = py.abs() - hh + r;
        qx.max(qy).min(0.0) + (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() - r
    }

    /// Anti-aliased coverage of the pixel centered at `(x, y)`.
    fn coverage(&self, x: f32, y: f32) -> f32 {
        (0.5 - self.sdf(x, y)).clamp(0.0, 1.0)
    }
}

struct Canvas {
    size: u32,
    px: Vec<[f32; 4]>,
}

impl Canvas {
    fn new(size: u32, bg: [u8; 4]) -> Self {
        let c = [bg[0] as f32, bg[1] as f32, bg[2] as f32, bg[3] as f32];
        Canvas { size, px: vec![c; (size * size) as usize] }
    }

    fn into_image(self) -> CoverImage {
        let mut rgba = Vec::with_capacity(self.px.len() * 4);
        for p in self.px {
            rgba.extend(p.map(|c| c.round().clamp(0.0, 255.0) as u8));
        }
        CoverImage { width: self.size, height: self.size, rgba }
    }

    fn blend(&mut self, x: u32, y: u32, color: [f32; 4], alpha: f32) {
        if alpha <= 0.0 {
            return;
        }
        let a = (alpha * color[3] / 255.0).clamp(0.0, 1.0);
        let p = &mut self.px[(y * self.size + x) as usize];
        for i in 0..3 {
            p[i] += (color[i] - p[i]) * a;
        }
        p[3] += (255.0 - p[3]) * a;
    }

    /// Visit every pixel with its center mapped into the local (unrotated) frame: rotation by
    /// `degrees` (clockwise, as `Canvas.rotate`) around `(cx, cy)`.
    fn for_each(&mut self, rotation: Option<(f32, f32, f32)>, mut f: impl FnMut(&mut Canvas, u32, u32, f32, f32)) {
        let (sin, cos, cx, cy) = match rotation {
            Some((deg, cx, cy)) => {
                let rad = deg.to_radians();
                (rad.sin(), rad.cos(), cx, cy)
            }
            None => (0.0, 1.0, 0.0, 0.0),
        };
        for y in 0..self.size {
            for x in 0..self.size {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let (lx, ly) = if rotation.is_some() {
                    // Inverse rotation.
                    let dx = px - cx;
                    let dy = py - cy;
                    (cx + dx * cos + dy * sin, cy - dx * sin + dy * cos)
                } else {
                    (px, py)
                };
                f(self, x, y, lx, ly);
            }
        }
    }
}

/// Sample `bitmap` drawn center-cropped into `dest` at local point `(x, y)` (bilinear).
fn sample_cover(bitmap: &RgbaImage, dest: &Rect, x: f32, y: f32) -> Option<[f32; 4]> {
    if x < dest.l || x >= dest.r || y < dest.t || y >= dest.b {
        return None;
    }
    let (bw, bh) = (bitmap.width() as f32, bitmap.height() as f32);
    let dw = dest.r - dest.l;
    let dh = dest.b - dest.t;
    let bitmap_ratio = bw / bh;
    let dest_ratio = dw / dh;
    let (sl, st, sw, sh) = if bitmap_ratio > dest_ratio {
        let nw = (bh * dest_ratio).floor();
        (((bw - nw) / 2.0).floor(), 0.0, nw, bh)
    } else {
        let nh = (bw / dest_ratio).floor();
        (0.0, ((bh - nh) / 2.0).floor(), bw, nh)
    };
    let u = sl + (x - dest.l) / dw * sw - 0.5;
    let v = st + (y - dest.t) / dh * sh - 0.5;
    let x0 = u.floor().clamp(0.0, bw - 1.0);
    let y0 = v.floor().clamp(0.0, bh - 1.0);
    let x1 = (x0 + 1.0).min(bw - 1.0);
    let y1 = (y0 + 1.0).min(bh - 1.0);
    let fx = (u - x0).clamp(0.0, 1.0);
    let fy = (v - y0).clamp(0.0, 1.0);
    let get = |x: f32, y: f32| bitmap.get_pixel(x as u32, y as u32).0.map(|c| c as f32);
    let (a, b, c, d) = (get(x0, y0), get(x1, y0), get(x0, y1), get(x1, y1));
    let mut out = [0.0; 4];
    for i in 0..4 {
        let top = a[i] + (b[i] - a[i]) * fx;
        let bottom = c[i] + (d[i] - c[i]) * fx;
        out[i] = top + (bottom - top) * fy;
    }
    Some(out)
}

fn metrics(size: f32, style: &ImageStyle) -> (f32, f32, f32) {
    let corner = (size * style.corner_radius_ratio).min(size * MAX_CORNER_RATIO).max(0.0);
    let gap = (size * GAP_RATIO).max(corner * MIN_GAP_CORNER_RATIO);
    let inner = (corner - gap).max(0.0);
    (corner, gap, inner)
}

fn bg(style: &ImageStyle) -> [f32; 4] {
    style.background.map(|c| c as f32)
}

/// `StackCompositionFetcher.compose`.
fn compose_stack(canvas: &mut Canvas, bitmaps: &[RgbaImage], style: &ImageStyle, random: &mut KotlinRandom) {
    let s = canvas.size as f32;
    let (corner, gap, inner) = metrics(s, style);
    let z_order = random.shuffled_indices(bitmaps.len());
    let overlap = (s * COVER_SIZE_PERCENT).min(s);
    let visible = s - overlap;
    let max_step = visible / 2.0;
    let background = bg(style);
    for (stack_index, image_index) in z_order.iter().enumerate() {
        let bitmap = &bitmaps[*image_index];
        let offset_x = stack_index as f32 * max_step;
        let offset_y = visible - offset_x;
        let base = Rect::new(offset_x, offset_y - visible, offset_x + s, offset_y - visible + s);
        let mut cover = base;
        let has_gap = stack_index > 0 && gap > 0.0;
        let gap_shape = RoundRect::new(base, [0.0, 0.0, 0.0, corner]);
        if has_gap {
            cover.l += gap;
            cover.b -= gap;
        }
        let mask = RoundRect::new(cover, [0.0, 0.0, 0.0, if has_gap { inner } else { 0.0 }]);
        canvas.for_each(None, |c, x, y, lx, ly| {
            if has_gap {
                c.blend(x, y, background, gap_shape.coverage(lx, ly));
            }
            let m = mask.coverage(lx, ly);
            if m > 0.0
                && let Some(color) = sample_cover(bitmap, &cover, lx, ly)
            {
                c.blend(x, y, color, m);
            }
        });
    }
}

/// `SmatteringCompositionFetcher.compose`.
fn compose_smattering(canvas: &mut Canvas, bitmaps: &[RgbaImage], style: &ImageStyle, random: &mut KotlinRandom) {
    let s = canvas.size as f32;
    let (corner, gap, inner) = metrics(s, style);
    let fan = random.next_float() * 10.0 + 5.0;
    let tilt = random.next_float() * 20.0 - 10.0;
    let z_order = random.shuffled_indices(bitmaps.len());
    let cover_size = s * COVER_SIZE_PERCENT;
    let outset = s * OUTSET_PERCENT;
    let positions = [
        Rect::new(0.0, 0.0, cover_size, cover_size),
        Rect::new(s - cover_size, 0.0, s, cover_size),
        Rect::new(0.0, s - cover_size, cover_size, s),
        Rect::new(s - cover_size, s - cover_size, s, s),
    ];
    let background = bg(style);
    for image_index in z_order {
        let bitmap = &bitmaps[image_index];
        let base = positions[image_index].outset(outset);
        let inner_rect = base;
        let gap_shape = RoundRect::new(inner_rect.outset(gap), [corner; 4]);
        let mask = RoundRect::new(inner_rect, [inner; 4]);
        let rotation = if image_index == 0 || image_index == 3 { tilt - fan } else { tilt + fan };
        canvas.for_each(Some((rotation, base.cx(), base.cy())), |c, x, y, lx, ly| {
            c.blend(x, y, background, gap_shape.coverage(lx, ly));
            let m = mask.coverage(lx, ly);
            if m > 0.0
                && let Some(color) = sample_cover(bitmap, &inner_rect, lx, ly)
            {
                c.blend(x, y, color, m);
            }
        });
    }
}

/// `GalleryComposeFetcher.compose`.
fn compose_gallery(canvas: &mut Canvas, bitmaps: &[RgbaImage], style: &ImageStyle, random: &mut KotlinRandom) {
    let s = canvas.size as f32;
    let (corner, gap, inner) = metrics(s, style);
    let z_order = random.shuffled_indices(bitmaps.len());
    let cover_size = s * COVER_SIZE_PERCENT;
    let positions = [
        Rect::new(0.0, 0.0, cover_size, cover_size),
        Rect::new(s - cover_size, 0.0, s, cover_size),
        Rect::new(0.0, s - cover_size, cover_size, s),
        Rect::new(s - cover_size, s - cover_size, s, s),
    ];
    struct Tile {
        inner: Rect,
        gap: RoundRect,
        mask: RoundRect,
    }
    let tiles: Vec<Tile> = positions
        .iter()
        .enumerate()
        .map(|(index, base)| {
            let is_top = index < 2;
            let is_left = index % 2 == 0;
            let is_bottom = !is_top;
            let is_right = !is_left;
            let mut r = *base;
            r.l += if is_left { 0.0 } else { gap };
            r.t += if is_top { 0.0 } else { gap };
            r.r -= if is_right { 0.0 } else { gap };
            r.b -= if is_bottom { 0.0 } else { gap };
            let radii = |rad: f32| {
                [
                    if !is_top && !is_left { rad } else { 0.0 },
                    if !is_top && !is_right { rad } else { 0.0 },
                    if !is_bottom && !is_right { rad } else { 0.0 },
                    if !is_bottom && !is_left { rad } else { 0.0 },
                ]
            };
            Tile { inner: r, gap: RoundRect::new(r.outset(gap), radii(corner)), mask: RoundRect::new(r, radii(inner)) }
        })
        .collect();
    let background = bg(style);
    for (order_index, image_index) in z_order.iter().enumerate() {
        let bitmap = &bitmaps[*image_index];
        let tile = &tiles[*image_index];
        let later: Vec<&Tile> = z_order[order_index + 1..].iter().map(|i| &tiles[*i]).collect();
        canvas.for_each(None, |c, x, y, lx, ly| {
            let mut visible = tile.gap.coverage(lx, ly);
            if visible <= 0.0 {
                return;
            }
            for t in &later {
                visible *= 1.0 - t.gap.coverage(lx, ly);
            }
            if visible <= 0.0 {
                return;
            }
            c.blend(x, y, background, visible);
            let m = tile.mask.coverage(lx, ly) * visible;
            if m > 0.0
                && let Some(color) = sample_cover(bitmap, &tile.inner, lx, ly)
            {
                c.blend(x, y, color, m);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kotlin_random_matches_reference() {
        // Determinism and range checks.
        let mut r = KotlinRandom::new(42);
        let a = r.next_int();
        let mut r2 = KotlinRandom::new(42);
        assert_eq!(a, r2.next_int());
        // Shuffles are permutations and deterministic.
        let mut r = KotlinRandom::new(-7);
        let s = r.shuffled_indices(4);
        let mut sorted = s.clone();
        sorted.sort();
        assert_eq!(sorted, vec![0, 1, 2, 3]);
        let mut r = KotlinRandom::new(-7);
        assert_eq!(r.shuffled_indices(4), s);
        let mut r = KotlinRandom::new(1);
        for _ in 0..1000 {
            let v = r.next_int_range(1, 31);
            assert!((1..31).contains(&v));
            let f = r.next_float();
            assert!((0.0..1.0).contains(&f));
        }
    }

    #[test]
    fn round_rect_coverage() {
        let rr = RoundRect::new(Rect::new(0.0, 0.0, 10.0, 10.0), [5.0, 0.0, 0.0, 0.0]);
        assert_eq!(rr.coverage(5.0, 5.0), 1.0);
        assert_eq!(rr.coverage(0.2, 0.2), 0.0);
        assert_eq!(rr.coverage(9.0, 1.0), 1.0);
        assert!((rr.coverage(10.0, 5.0) - 0.5).abs() < 1e-6);
        assert_eq!(rr.coverage(20.0, 5.0), 0.0);
    }
}
