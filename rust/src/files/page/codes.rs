//! pen and color codes, and device screens

use crate::files::codes::codes;
pub use crate::files::codes::{Color, UnknownCode};

codes! {
    /// an inline format mark in typed text, which starts or ends bold or italic
    InlineFormat {
        /// bold starts
        BoldOn = 1,
        /// bold ends
        BoldOff = 2,
        /// italic starts
        ItalicOn = 3,
        /// italic ends
        ItalicOff = 4,
    }
}

codes! {
    /// the tool a stroke was drawn with, where a variant ending in `2` is a later code
    /// that [`Pen::tool`] maps to the same tool
    Pen {
        /// a paintbrush
        Brush = 0,
        /// a pencil
        Pencil = 1,
        /// a ballpoint pen
        Ballpoint = 2,
        /// a marker
        Marker = 3,
        /// a fineliner
        Fineliner = 4,
        /// a highlighter
        Highlighter = 5,
        /// the eraser
        Eraser = 6,
        /// a mechanical pencil
        MechanicalPencil = 7,
        /// the area eraser
        EraseArea = 8,
        /// a paintbrush, later code
        Brush2 = 12,
        /// a mechanical pencil, later code
        MechanicalPencil2 = 13,
        /// a pencil, later code
        Pencil2 = 14,
        /// a ballpoint pen, later code
        Ballpoint2 = 15,
        /// a marker, later code
        Marker2 = 16,
        /// a fineliner, later code
        Fineliner2 = 17,
        /// a highlighter, later code
        Highlighter2 = 18,
        /// a calligraphy pen
        Calligraphy = 21,
        /// a shader
        Shader = 23,
    }
}

/// a tool a stroke is drawn with, whichever of its [`Pen`] codes names it
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Tool {
    /// a paintbrush
    Brush,
    /// a pencil
    Pencil,
    /// a ballpoint pen
    Ballpoint,
    /// a marker
    Marker,
    /// a fineliner
    Fineliner,
    /// a highlighter
    Highlighter,
    /// the eraser
    Eraser,
    /// a mechanical pencil
    MechanicalPencil,
    /// the area eraser
    EraseArea,
    /// a calligraphy pen
    Calligraphy,
    /// a shader
    Shader,
}

impl Pen {
    /// the tool whichever code names it, or `None` for an unknown code
    #[must_use]
    pub const fn tool(self) -> Option<Tool> {
        match self {
            Self::Brush | Self::Brush2 => Some(Tool::Brush),
            Self::Pencil | Self::Pencil2 => Some(Tool::Pencil),
            Self::Ballpoint | Self::Ballpoint2 => Some(Tool::Ballpoint),
            Self::Marker | Self::Marker2 => Some(Tool::Marker),
            Self::Fineliner | Self::Fineliner2 => Some(Tool::Fineliner),
            Self::Highlighter | Self::Highlighter2 => Some(Tool::Highlighter),
            Self::Eraser => Some(Tool::Eraser),
            Self::MechanicalPencil | Self::MechanicalPencil2 => Some(Tool::MechanicalPencil),
            Self::EraseArea => Some(Tool::EraseArea),
            Self::Calligraphy => Some(Tool::Calligraphy),
            Self::Shader => Some(Tool::Shader),
            Self::Other(_) => None,
        }
    }
}

impl Tool {
    /// whether it is one of the erasers, whose strokes are not drawn
    #[must_use]
    pub const fn is_eraser(self) -> bool {
        matches!(self, Self::Eraser | Self::EraseArea)
    }

    /// whether it is the highlighter, drawn see-through under the ink
    #[must_use]
    pub const fn is_highlighter(self) -> bool {
        matches!(self, Self::Highlighter)
    }
}

/// a reMarkable display
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct DeviceScreen {
    /// the marketing name
    pub name: &'static str,
    /// native portrait width in pixels
    pub width: u32,
    /// native portrait height in pixels
    pub height: u32,
    /// display density in dots per inch
    pub dpi: u32,
}

/// a reMarkable device, by model number
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DeviceModel {
    /// reMarkable 1, `RM100`
    Rm100,
    /// reMarkable 2, `RM110`
    Rm110,
    /// reMarkable Paper Pro, `RM02A`
    Rm02a,
    /// reMarkable Paper Pro Move, `RM03A`
    Rm03a,
    /// reMarkable Paper Pure, `RM102`
    Rm102,
}

impl DeviceModel {
    /// every known model
    pub const ALL: [Self; 5] = [
        Self::Rm100,
        Self::Rm110,
        Self::Rm02a,
        Self::Rm03a,
        Self::Rm102,
    ];

    /// the model for a model number such as `RM110`, if known
    #[must_use]
    pub fn from_model_number(number: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|model| model.model_number() == number)
    }

    /// the model number, such as `RM110`
    #[must_use]
    pub const fn model_number(self) -> &'static str {
        match self {
            Self::Rm100 => "RM100",
            Self::Rm110 => "RM110",
            Self::Rm02a => "RM02A",
            Self::Rm03a => "RM03A",
            Self::Rm102 => "RM102",
        }
    }

    /// the model's display
    #[must_use]
    pub const fn screen(self) -> DeviceScreen {
        let (name, width, height, dpi) = match self {
            Self::Rm100 => ("reMarkable 1", 1404, 1872, 226),
            Self::Rm110 => ("reMarkable 2", 1404, 1872, 226),
            Self::Rm02a => ("reMarkable Paper Pro", 1620, 2160, 229),
            Self::Rm03a => ("reMarkable Paper Pro Move", 954, 1696, 264),
            Self::Rm102 => ("reMarkable Paper Pure", 1404, 1872, 226),
        };
        DeviceScreen {
            name,
            width,
            height,
            dpi,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DeviceModel, Pen, Tool};

    #[test]
    fn round_trips_every_pen_code() {
        for code in 0..32 {
            assert_eq!(Pen::from_code(code).code(), code);
        }
        assert!(matches!(Pen::from_code(99), Pen::Other(code) if code.get() == 99));
        assert_eq!(Pen::from(15), Pen::Ballpoint2);
        assert_eq!(u32::from(Pen::Ballpoint2), 15);
    }

    #[test]
    fn folds_both_pen_families() {
        assert_eq!(Pen::from_code(2).tool(), Some(Tool::Ballpoint));
        assert_eq!(Pen::from_code(15).tool(), Some(Tool::Ballpoint));
        assert_eq!(Pen::from_code(12).tool(), Some(Tool::Brush));
        assert_eq!(Pen::from_code(13).tool(), Some(Tool::MechanicalPencil));
        assert_eq!(Pen::from_code(14).tool(), Some(Tool::Pencil));
        assert_eq!(Pen::from_code(16).tool(), Some(Tool::Marker));
        assert_eq!(Pen::from_code(17).tool(), Some(Tool::Fineliner));
        assert_eq!(Pen::from_code(18).tool(), Some(Tool::Highlighter));
        assert_eq!(Pen::Shader.tool(), Some(Tool::Shader));
        assert_eq!(Pen::from_code(99).tool(), None);
    }

    #[test]
    fn classes_the_erasers_and_the_highlighter() {
        let erasers: Vec<Pen> = (0..32)
            .map(Pen::from_code)
            .filter(|pen| pen.tool().is_some_and(Tool::is_eraser))
            .collect();
        assert_eq!(erasers, [Pen::Eraser, Pen::EraseArea]);
        let highlighters: Vec<Pen> = (0..32)
            .map(Pen::from_code)
            .filter(|pen| pen.tool().is_some_and(Tool::is_highlighter))
            .collect();
        assert_eq!(highlighters, [Pen::Highlighter, Pen::Highlighter2]);
    }

    #[test]
    fn a_known_code_is_only_its_named_variant() {
        use std::collections::HashSet;
        let pens: HashSet<Pen> = (0..32).map(Pen::from_code).collect();
        assert_eq!(pens.len(), 32);
        for code in 0..32 {
            let pen = Pen::from_code(code);
            assert_eq!(Pen::from_code(pen.code()), pen);
        }
    }

    #[test]
    fn describes_every_device() {
        for model in DeviceModel::ALL {
            assert_eq!(
                DeviceModel::from_model_number(model.model_number()),
                Some(model)
            );
        }
        assert_eq!(DeviceModel::from_model_number("RM999"), None);
        let screen = DeviceModel::Rm03a.screen();
        assert_eq!((screen.width, screen.height, screen.dpi), (954, 1696, 264));
        assert_eq!(DeviceModel::Rm02a.screen().name, "reMarkable Paper Pro");
    }
}
