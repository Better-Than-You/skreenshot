//! Icons as SVG path data on a 24x24 grid, stroked 2 px with square caps and miter joins.
//! Taken unchanged from the approved mock-ups.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Camera,
    Video,
    Region,
    Fullscreen,
    Window,
    LastRegion,
    Scrolling,
    AllOutputs,
    Monitor,
    Mic,
    Speaker,
    Movie,
    ArrowDown,
    ArrowUp,
    Pause,
    Play,
    Stop,
    Close,
}

pub const SLASH: &str = "M4 3l17 17";

impl Icon {
    pub fn path(self) -> &'static str {
        match self {
            Icon::Camera => {
                "M4 7.5h3.2L9 5h6l1.8 2.5H20V19H4z M12 16.2a3.2 3.2 0 1 0 0-6.4 3.2 3.2 0 0 0 0 6.4z"
            }
            Icon::Video => "M4 6h12v12H4z M16 10.5l4-3v9l-4-3",
            Icon::Region => "M4 8.5V4h4.5 M13.5 4H18v4.5 M4 13.5V18h4.5 M17 13v8 M13 17h8",
            Icon::Fullscreen => "M4 9V4h5 M15 4h5v5 M20 15v5h-5 M9 20H4v-5",
            Icon::Window => "M4 4h16v16H4z",
            Icon::LastRegion => "M5.6 9.2A7.2 7.2 0 1 0 12 5.3H8.5 M11.5 2.2L8.4 5.3l3.1 3.1",
            Icon::Scrolling => "M8 9l4-4 4 4 M8 15l4 4 4-4",
            Icon::AllOutputs => "M4 4h6v6H4z M14 4h6v6h-6z M4 14h6v6H4z M14 14h6v6h-6z",
            Icon::Monitor => "M3 5h18v11.5H3z M8.5 20h7",
            Icon::Mic => "M9 6a3 3 0 0 1 6 0v5a3 3 0 0 1-6 0z M5.5 11a6.5 6.5 0 0 0 13 0 M12 17.5V21",
            Icon::Speaker => "M4 9.5v5h3.5L12 18.5v-13L7.5 9.5z M15.5 9a4 4 0 0 1 0 6 M17.5 6a8 8 0 0 1 0 12",
            Icon::Movie => "M4 9h16v10H4z M4 9l1.5-4H20v4 M10 5L8.5 9 M15 5l-1.5 4",
            Icon::ArrowDown => "M7 10l5 5 5-5",
            Icon::ArrowUp => "M7 15l5-5 5 5",
            Icon::Pause => "M4 4h5v16H4z M15 4h5v16h-5z",
            Icon::Play => "M8 5l11 7-11 7z",
            Icon::Stop => "M5 5h14v14H5z",
            Icon::Close => "M5 5l14 14 M19 5L5 19",
        }
    }
}
