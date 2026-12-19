//! Tiles: the user-arrangeable boxes the window is cut into.
//! Positions/sizes are in grid cells so layouts survive DPI and window changes.

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum TileKind {
    Cpu,
    Gpu,
    Memory,
    Network,
    Disk,
    Fans,
    Temps,
    /// one sensor, big number + graph (or ring)
    Sensor,
    /// a custom list of sensors
    List,
    Clock,
    System,
    /// overclocker view: clocks, Vcore, power, per-thread load
    CpuDetail,
    /// overclocker view: clocks, power vs limit, clock limiters
    GpuDetail,
    /// CPU + GPU (+ DRAM) power estimate
    Power,
    /// UPS status, load and battery estimates
    Ups,
    /// Top processes ranked by CPU or memory usage
    Processes,
    /// Master volume slider, live audio waves, mute, and device switching
    Audio,
    /// a tile drawn by an extension (Settings > Extensions adds it)
    Extension,
}

pub const ALL_KINDS: &[TileKind] = &[
    TileKind::Cpu,
    TileKind::Gpu,
    TileKind::Memory,
    TileKind::Network,
    TileKind::Disk,
    TileKind::Fans,
    TileKind::Temps,
    TileKind::Sensor,
    TileKind::List,
    TileKind::Clock,
    TileKind::System,
    TileKind::CpuDetail,
    TileKind::GpuDetail,
    TileKind::Power,
    TileKind::Ups,
    TileKind::Processes,
    TileKind::Audio,
];

impl TileKind {
    pub fn label(self) -> &'static str {
        match self {
            TileKind::Cpu => "CPU",
            TileKind::Gpu => "GPU",
            TileKind::Memory => "Memory",
            TileKind::Network => "Network",
            TileKind::Disk => "Disks",
            TileKind::Fans => "Fans",
            TileKind::Temps => "Temperatures",
            TileKind::Sensor => "Single sensor",
            TileKind::List => "Sensor list",
            TileKind::Clock => "Clock",
            TileKind::System => "System",
            TileKind::CpuDetail => "CPU detail",
            TileKind::GpuDetail => "GPU detail",
            TileKind::Power => "Power",
            TileKind::Ups => "UPS",
            TileKind::Processes => "Top Processes",
            TileKind::Audio => "Audio",
            TileKind::Extension => "Extension",
        }
    }
    pub fn default_size(self) -> (i32, i32) {
        match self {
            TileKind::Cpu | TileKind::Gpu => (10, 8),
            TileKind::Memory => (10, 8),
            TileKind::Network | TileKind::Disk | TileKind::Fans => (10, 6),
            TileKind::Temps | TileKind::List => (10, 7),
            TileKind::Sensor => (6, 5),
            TileKind::Clock => (8, 4),
            TileKind::System => (12, 5),
            TileKind::CpuDetail | TileKind::GpuDetail => (12, 7),
            TileKind::Power => (8, 7),
            TileKind::Ups => (14, 9),
            TileKind::Processes => (12, 8),
            TileKind::Audio => (10, 8),
            TileKind::Extension => (10, 9),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ProcSort {
    #[default]
    Cpu,
    Memory,
}

impl ProcSort {
    pub fn is_cpu(&self) -> bool {
        matches!(self, ProcSort::Cpu)
    }
    pub fn label(self) -> &'static str {
        match self {
            ProcSort::Cpu => "CPU %",
            ProcSort::Memory => "RAM",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SensorStyle {
    #[default]
    Auto,
    Ring,
    Graph,
    Number,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Tile {
    pub id: u64,
    pub kind: TileKind,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    /// custom title (empty = automatic)
    pub title: String,
    /// sensor ids or "@role" keys (Sensor / List / Temps / Fans filters)
    pub sensors: Vec<String>,
    pub style: SensorStyle,
    /// background opacity for this tile (None = the global setting)
    pub opacity: Option<f32>,
    /// sort column for Top Processes tiles (CPU % or RAM)
    #[serde(default, skip_serializing_if = "ProcSort::is_cpu")]
    pub proc_sort: ProcSort,
    /// extension id (Extension tiles)
    #[serde(skip_serializing_if = "String::is_empty")]
    pub ext: String,
}

impl Default for Tile {
    fn default() -> Self {
        Self {
            id: 0,
            kind: TileKind::Sensor,
            x: 0,
            y: 0,
            w: 6,
            h: 5,
            title: String::new(),
            sensors: Vec::new(),
            style: SensorStyle::Auto,
            opacity: None,
            proc_sort: ProcSort::Cpu,
            ext: String::new(),
        }
    }
}

impl Tile {
    pub fn new(id: u64, kind: TileKind, x: i32, y: i32, w: i32, h: i32) -> Self {
        Self {
            id,
            kind,
            x,
            y,
            w,
            h,
            ..Default::default()
        }
    }
}

pub fn default_tiles() -> Vec<Tile> {
    use TileKind::*;
    vec![
        Tile::new(1, Cpu, 0, 0, 10, 8),
        Tile::new(2, Gpu, 10, 0, 11, 8),
        Tile::new(3, Memory, 21, 0, 10, 8),
        Tile::new(4, Fans, 0, 8, 10, 6),
        Tile::new(5, Network, 10, 8, 11, 6),
        Tile::new(6, Disk, 21, 8, 10, 6),
        Tile::new(7, Temps, 0, 14, 14, 6),
        Tile::new(8, Clock, 14, 14, 7, 6),
        Tile::new(9, System, 21, 14, 10, 6),
    ]
}

/// Layouts offered in Settings → Layouts.
pub fn builtin_presets() -> Vec<crate::config::Preset> {
    use TileKind::*;
    let p = |name: &str, tiles: Vec<Tile>| {
        let (c, r) = extent(&tiles);
        crate::config::Preset {
            name: name.into(),
            grid_cols: c,
            grid_rows: r,
            tiles,
        }
    };
    vec![
        p("Default", default_tiles()),
        p(
            "Compact",
            vec![
                Tile::new(1, Cpu, 0, 0, 10, 8),
                Tile::new(2, Gpu, 10, 0, 10, 8),
                Tile::new(3, Memory, 0, 8, 10, 6),
                Tile::new(4, Fans, 10, 8, 10, 6),
            ],
        ),
        p(
            "Strip",
            vec![
                Tile::new(1, Cpu, 0, 0, 9, 6),
                Tile::new(2, Gpu, 9, 0, 9, 6),
                Tile::new(3, Memory, 18, 0, 9, 6),
                Tile::new(4, Fans, 27, 0, 9, 6),
                Tile::new(5, Network, 36, 0, 9, 6),
            ],
        ),
    ]
}

/// First free spot (top-left scan) for a w*h tile within `cols` columns.
pub fn find_free(tiles: &[Tile], w: i32, h: i32, cols: i32) -> (i32, i32) {
    let cols = cols.max(w);
    for y in 0..200 {
        for x in 0..=(cols - w) {
            let free = tiles
                .iter()
                .all(|t| x + w <= t.x || t.x + t.w <= x || y + h <= t.y || t.y + t.h <= y);
            if free {
                return (x, y);
            }
        }
    }
    (0, 0)
}

/// Columns × rows covered by the tiles.
pub fn extent(tiles: &[Tile]) -> (i32, i32) {
    tiles
        .iter()
        .fold((0, 0), |(c, r), t| (c.max(t.x + t.w), r.max(t.y + t.h)))
}
