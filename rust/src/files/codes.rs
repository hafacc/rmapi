//! the codes a file stores for a value it names from a fixed list, and the colors

/// a code this crate does not know, so that a known one is only ever its named variant
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UnknownCode<T>(pub(crate) T);

impl<T: Copy> UnknownCode<T> {
    /// the code
    #[must_use]
    pub const fn get(self) -> T {
        self.0
    }
}

macro_rules! codes {
    ($(#[$meta:meta])* $name:ident { $($(#[$variant_meta:meta])* $variant:ident = $code:literal,)* }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum $name {
            $($(#[$variant_meta])* $variant,)*
            /// a code this crate does not know, which only a value made from a code gives
            Other($crate::files::codes::UnknownCode<u32>),
        }

        impl $name {
            /// the value for `code`
            #[must_use]
            pub const fn from_code(code: u32) -> Self {
                match code {
                    $($code => $name::$variant,)*
                    other => $name::Other($crate::files::codes::UnknownCode(other)),
                }
            }

            /// the code stored in the file
            #[must_use]
            pub const fn code(self) -> u32 {
                match self {
                    $($name::$variant => $code,)*
                    $name::Other(other) => other.get(),
                }
            }
        }

        impl From<u32> for $name {
            fn from(code: u32) -> Self {
                $name::from_code(code)
            }
        }

        impl From<$name> for u32 {
            fn from(value: $name) -> u32 {
                value.code()
            }
        }
    };
}

#[cfg(feature = "page")]
pub(crate) use codes;

codes! {
    /// the color a stroke or highlight was drawn in
    Color {
        /// black
        Black = 0,
        /// gray
        Gray = 1,
        /// white
        White = 2,
        /// yellow
        Yellow = 3,
        /// green
        Green = 4,
        /// pink
        Pink = 5,
        /// blue
        Blue = 6,
        /// red
        Red = 7,
        /// gray where strokes overlap
        GrayOverlap = 8,
        /// the stroke's own `color_rgba`
        Highlight = 9,
        /// green, later code
        Green2 = 10,
        /// cyan
        Cyan = 11,
        /// magenta
        Magenta = 12,
        /// yellow, later code
        Yellow2 = 13,
    }
}

impl Color {
    /// the color to draw it in on a white page, as `0xRRGGBB`, black for an unknown code
    // unconfirmed against the tablet: the colors renderers of the format use
    #[must_use]
    pub const fn display_rgb(self) -> u32 {
        match self {
            Self::Gray | Self::GrayOverlap => 0x88_88_88,
            Self::White => 0xff_ff_ff,
            Self::Yellow | Self::Yellow2 | Self::Highlight => 0xf5_d0_00,
            Self::Green | Self::Green2 => 0x2e_9e_3e,
            Self::Pink => 0xff_6f_b0,
            Self::Blue => 0x2d_5b_d8,
            Self::Red => 0xd6_28_28,
            Self::Cyan => 0x00_a6_c8,
            Self::Magenta => 0xc2_18_8f,
            Self::Black | Self::Other(_) => 0x00_00_00,
        }
    }
}

// a `.highlights` file writes a color as its code
impl serde::Serialize for Color {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u32(self.code())
    }
}

impl<'de> serde::Deserialize<'de> for Color {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        u32::deserialize(deserializer).map(Self::from_code)
    }
}

#[cfg(test)]
mod tests {
    use super::Color;

    #[test]
    fn round_trips_every_color_code() {
        for code in 0..32 {
            assert_eq!(Color::from_code(code).code(), code);
        }
        assert_eq!(Color::from_code(9), Color::Highlight);
        assert_eq!(Color::from_code(13), Color::Yellow2);
        assert!(matches!(Color::from_code(99), Color::Other(code) if code.get() == 99));
        assert_eq!(Color::from(9), Color::Highlight);
        assert_eq!(u32::from(Color::Highlight), 9);
    }

    #[test]
    fn draws_each_family_of_codes_alike() {
        assert_eq!(Color::Black.display_rgb(), 0);
        assert_eq!(Color::Green.display_rgb(), Color::Green2.display_rgb());
        assert_eq!(Color::Yellow.display_rgb(), Color::Yellow2.display_rgb());
        assert_eq!(Color::Gray.display_rgb(), Color::GrayOverlap.display_rgb());
        assert_eq!(Color::Red.display_rgb(), 0xd6_28_28);
        assert_eq!(Color::from_code(99).display_rgb(), 0);
    }

    #[test]
    fn writes_its_code_as_a_number() {
        assert_eq!(serde_json::to_string(&Color::Blue).unwrap(), "6");
        assert_eq!(serde_json::from_str::<Color>("13").unwrap(), Color::Yellow2);
        assert!(serde_json::from_str::<Color>("-1").is_err());
    }
}
