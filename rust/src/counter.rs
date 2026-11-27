//! the macro that defines a counter a caller passes back

/// define a `Copy` counter over a `u64`, with `from_raw`, `to_raw` and `Default` for a binding
macro_rules! counter {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        #[cfg_attr(any(test, feature = "bindings"), derive(Default))]
        pub struct $name(pub(crate) u64);

        impl $name {
            /// the counter a number from [`to_raw`](Self::to_raw) stands for
            #[cfg(feature = "bindings")]
            #[must_use]
            pub const fn from_raw(raw: u64) -> Self {
                Self(raw)
            }

            /// the counter as a number, for a binding to pass through
            #[cfg(feature = "bindings")]
            #[must_use]
            pub const fn to_raw(self) -> u64 {
                self.0
            }
        }

        #[cfg(test)]
        impl std::ops::Add<u64> for $name {
            type Output = Self;

            fn add(self, more: u64) -> Self {
                Self(self.0 + more)
            }
        }

        #[cfg(test)]
        impl std::ops::Sub<u64> for $name {
            type Output = Self;

            fn sub(self, less: u64) -> Self {
                Self(self.0 - less)
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                std::fmt::Display::fmt(&self.0, formatter)
            }
        }
    };
}

pub(crate) use counter;
