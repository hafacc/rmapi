//! the tablet's own papers, in rmapi's versions, and the names pages give templates by

use crate::entities::ItemId;
use crate::files::Template;

/// the template a page names in its `.content`
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PageTemplate {
    /// one of the tablet's own papers
    BuiltIn(Paper),
    /// a template item of the account, which [`ClientFiles::template`] reads
    ///
    #[cfg_attr(
        feature = "client",
        doc = "[`ClientFiles::template`]: crate::ClientFiles::template"
    )]
    #[cfg_attr(
        not(feature = "client"),
        doc = "[`ClientFiles::template`]: crate#features"
    )]
    Account {
        /// the template item
        id: ItemId,
        /// whether the page names it with `:l`, for landscape, rather than `:p`
        landscape: bool,
    },
    /// a template the tablet holds that rmapi has no version of, such as a paper of other
    /// firmware or one put on the tablet by hand, which draws nothing here
    OnTablet {
        /// the name the page gives it by, as written
        name: String,
    },
}

impl PageTemplate {
    /// the template a page's `template` names, or `None` for an empty name or a `:p` or
    /// `:l` name whose id does not read
    ///
    /// `<id>:p` and `<id>:l` name a template item of the account. A paper of the tablet's
    /// is named as [`Paper::page_name`] writes it, such as `P Lines small`, `P Dots S` or
    /// `Isometric`, or `LS Week` for one of its landscape papers; case and spacing are
    /// forgiven, and `P Dots small` is also `P Dots S`. Any other name is a template
    /// [`OnTablet`](Self::OnTablet).
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        let name = name.trim();
        if let Some((id, side)) = name.rsplit_once(':') {
            let landscape = match side {
                "p" => false,
                "l" => true,
                _ => return None,
            };
            let id = ItemId::parse(id).ok()?;
            return Some(Self::Account { id, landscape });
        }
        if name.is_empty() {
            return None;
        }
        let paper = Paper::ALL
            .iter()
            .copied()
            .find(|paper| same_name(name, paper.page_name()))
            .or_else(|| same_name(name, "P Dots small").then_some(Paper::DotsSmall));
        Some(paper.map_or_else(
            || Self::OnTablet {
                name: name.to_owned(),
            },
            Self::BuiltIn,
        ))
    }
}

/// the name a page gives the template by, which [`PageTemplate::parse`] reads back
impl std::fmt::Display for PageTemplate {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BuiltIn(paper) => formatter.write_str(paper.page_name()),
            Self::Account { id, landscape } => {
                let side = if *landscape { 'l' } else { 'p' };
                write!(formatter, "{id}:{side}")
            }
            Self::OnTablet { name } => formatter.write_str(name),
        }
    }
}

/// whether `written` is `known`, forgiving case and spacing
fn same_name(written: &str, known: &str) -> bool {
    let mut written = written.split_whitespace();
    let mut known = known.split_whitespace();
    loop {
        match (written.next(), known.next()) {
            (None, None) => return true,
            (Some(word), Some(known_word)) if word.eq_ignore_ascii_case(known_word) => {}
            _ => return false,
        }
    }
}

/// the papers, each with the name a page gives it and the file of rmapi's version of it
macro_rules! papers {
    ($($(#[doc = $doc:literal])* $paper:ident = $name:literal, $file:literal;)*) => {
        /// one of the tablet's papers, which rmapi has its own version of
        ///
        /// The `Landscape` ones, named `LS ` then the paper, are the tablet's papers for a
        /// landscape notebook's pages.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum Paper {
            $($(#[doc = $doc])* $paper,)*
        }

        impl Paper {
            /// every paper, in the order the tablet lists them
            pub const ALL: &'static [Self] = &[$(Self::$paper),*];

            /// the name a page gives this paper by, as the tablet writes it
            #[must_use]
            pub const fn page_name(self) -> &'static str {
                match self {
                    $(Self::$paper => $name,)*
                }
            }

            /// rmapi's version of this paper, as written in its file
            const fn written(self) -> &'static str {
                match self {
                    $(Self::$paper => include_str!(concat!("builtin/", $file)),)*
                }
            }
        }
    };
}

papers! {
    /// nothing drawn
    Blank = "Blank", "blank.template";
    /// an isometric grid: lines at 30 degrees each way, and upright through their crossings
    Isometric = "Isometric", "isometric.template";
    /// music staves of five lines, 107 pixels high
    Notes = "Notes", "notes.template";
    /// two-point perspective: lines from a vanishing point at each side, over level rules
    Perspective1 = "Perspective1", "perspective1.template";
    /// one-point perspective: rectangles nested toward the middle, and lines out from it
    Perspective2 = "Perspective2", "perspective2.template";
    /// eight framed bass tab staves of four lines
    BassTab = "P Bass tab", "p-bass-tab.template";
    /// calligraphy guides: bands of rules 48 pixels apart, all but one dashed, crossed by
    /// slanted lines
    CalligraphyLarge = "P Calligraphy large", "p-calligraphy-large.template";
    /// calligraphy guides: bands of rules 40.2 pixels apart, all but one dashed, crossed by
    /// slanted lines
    CalligraphyMedium = "P Calligraphy medium", "p-calligraphy-medium.template";
    /// a box at the start of each rule, under a heading marked Deadline
    Checklist = "P Checklist", "p-checklist.template";
    /// Cornell notes: rules 76.4 pixels apart beside a cue column, over a space for a summary
    Cornell = "P Cornell", "p-cornell.template";
    /// a day planner: a Day heading, a date, and rules 116.5 pixels apart beside a time column
    Day = "P Day", "p-day.template";
    /// small square dots 78 pixels apart
    DotsLarge = "P Dots large", "p-dots-large.template";
    /// small square dots 42.5 pixels apart
    DotsSmall = "P Dots S", "p-dots-s.template";
    /// small square dots 42.5 pixels apart on the lower half of the page
    DotsSmallBottom = "P Dots S bottom", "p-dots-s-bottom.template";
    /// small square dots 42.5 pixels apart on the upper half of the page
    DotsSmallTop = "P Dots S top", "p-dots-s-top.template";
    /// storyboard frames two across, each over five rules
    FourStoryboards = "P Four storyboards", "p-four-storyboards.template";
    /// squares of 78.3 pixels on the lower half of the page
    GridBottom = "P Grid bottom", "p-grid-bottom.template";
    /// squares of 104 pixels
    GridLarge = "P Grid large", "p-grid-large.template";
    /// squares of 104 pixels, right of a blank margin
    GridMarginLarge = "P Grid margin large", "p-grid-margin-large.template";
    /// squares of 78.3 pixels, right of a blank margin
    GridMarginMedium = "P Grid margin med", "p-grid-margin-med.template";
    /// squares of 78.3 pixels
    GridMedium = "P Grid medium", "p-grid-medium.template";
    /// squares of 52 pixels
    GridSmall = "P Grid small", "p-grid-small.template";
    /// squares of 78.3 pixels on the upper half of the page
    GridTop = "P Grid top", "p-grid-top.template";
    /// guitar chord boxes, four across
    GuitarChords = "P Guitar chords", "p-guitar-chords.template";
    /// six framed guitar tab staves of six lines
    GuitarTab = "P Guitar tab", "p-guitar-tab.template";
    /// hexagons with sides of 64.8 pixels
    HexagonLarge = "P Hexagon large", "p-hexagon-large.template";
    /// hexagons with sides of 50.6 pixels
    HexagonMedium = "P Hexagon medium", "p-hexagon-medium.template";
    /// hexagons with sides of 25.3 pixels
    HexagonSmall = "P Hexagon small", "p-hexagon-small.template";
    /// rules 78.7 pixels apart on the lower half of the page
    LinedBottom = "P Lined bottom", "p-lined-bottom.template";
    /// a rule for a heading, then rules 78.7 pixels apart
    LinedHeading = "P Lined heading", "p-lined-heading.template";
    /// rules 78.7 pixels apart on the upper half of the page
    LinedTop = "P Lined top", "p-lined-top.template";
    /// rules 97 pixels apart, with a space above
    LinesLarge = "P Lines large", "p-lines-large.template";
    /// rules 78.7 pixels apart, with a space above
    LinesMedium = "P Lines medium", "p-lines-medium.template";
    /// rules 52 pixels apart
    LinesSmall = "P Lines small", "p-lines-small.template";
    /// rules 97 pixels apart, with a margin line
    MarginLarge = "P Margin large", "p-margin-large.template";
    /// rules 78.7 pixels apart, with a margin line
    MarginMedium = "P Margin medium", "p-margin-medium.template";
    /// rules 52 pixels apart, with a margin line
    MarginSmall = "P Margin small", "p-margin-small.template";
    /// large storyboard frames one across, each over six rules
    OneStoryboard = "P One storyboard", "p-one-storyboard.template";
    /// four piano grand staves, two staves of five lines joined by a brace
    PianoSheetLarge = "P Piano sheet large", "p-piano-sheet-large.template";
    /// five piano grand staves, two staves of five lines joined by a brace
    PianoSheetMedium = "P Piano sheet medium", "p-piano-sheet-medium.template";
    /// six piano grand staves, two staves of five lines joined by a brace
    PianoSheetSmall = "P Piano sheet small", "p-piano-sheet-small.template";
    /// storyboard frames one across, each over five rules
    TwoStoryboards = "P Two storyboards", "p-two-storyboards.template";
    /// US college ruled: rules 62 pixels apart, with a double margin line
    UsCollege = "P US College", "p-us-college.template";
    /// US legal ruled: rules 56.5 pixels apart, with a double margin line
    UsLegal = "P US Legal", "p-us-legal.template";
    /// a week planner: a column for each day, Monday to Sunday, under a Week heading
    Week = "P Week", "p-week.template";
    /// a week planner: a box per day, Monday to Thursday two to a row, then Friday to Sunday
    Week2 = "P Week 2", "p-week-2.template";
    /// a week planner: a column for each day, Sunday to Saturday, under a Week heading
    WeekUs = "P Week US", "p-week-us.template";
    /// calligraphy guides: bands of rules 48 pixels apart, all but one dashed, crossed by
    /// slanted lines
    LandscapeCalligraphyLarge = "LS Calligraphy large", "ls-calligraphy-large.template";
    /// calligraphy guides: bands of rules 40.6 pixels apart, all but one dashed, crossed by
    /// slanted lines
    LandscapeCalligraphyMedium = "LS Calligraphy medium", "ls-calligraphy-medium.template";
    /// a box at the start of each rule, under a heading marked Deadline
    LandscapeChecklist = "LS Checklist", "ls-checklist.template";
    /// a box at the start of each rule, in two columns, under a heading marked Deadline
    LandscapeChecklistDouble = "LS Checklist double", "ls-checklist-double.template";
    /// a day planner: a Day heading, a date, and rules 116.5 pixels apart beside a time column
    LandscapeDayPlanner = "LS Dayplanner", "ls-dayplanner.template";
    /// small square dots 42.5 pixels apart on the lower half of the page
    LandscapeDotsBottom = "LS Dots bottom", "ls-dots-bottom.template";
    /// small square dots 42.5 pixels apart on the upper half of the page
    LandscapeDotsTop = "LS Dots top", "ls-dots-top.template";
    /// storyboard frames two across, each over three rules
    LandscapeFourStoryboards = "LS Four storyboards", "ls-four-storyboards.template";
    /// squares of 78.3 pixels on the lower half of the page
    LandscapeGridBottom = "LS Grid bottom", "ls-grid-bottom.template";
    /// squares of 104 pixels, right of a blank margin
    LandscapeGridMarginLarge = "LS Grid margin large", "ls-grid-margin-large.template";
    /// squares of 78.3 pixels, right of a blank margin
    LandscapeGridMarginMedium = "LS Grid margin med", "ls-grid-margin-med.template";
    /// squares of 78.3 pixels on the upper half of the page
    LandscapeGridTop = "LS Grid top", "ls-grid-top.template";
    /// rules 78.7 pixels apart on the lower half of the page
    LandscapeLinesBottom = "LS Lines bottom", "ls-lines-bottom.template";
    /// rules 78.7 pixels apart, with a space above
    LandscapeLinesMedium = "LS Lines medium", "ls-lines-medium.template";
    /// rules 52 pixels apart
    LandscapeLinesSmall = "LS Lines small", "ls-lines-small.template";
    /// rules 78.7 pixels apart on the upper half of the page
    LandscapeLinesTop = "LS Lines top", "ls-lines-top.template";
    /// rules 78.7 pixels apart, with a margin line
    LandscapeMarginMedium = "LS Margin medium", "ls-margin-medium.template";
    /// rules 52 pixels apart, with a margin line
    LandscapeMarginSmall = "LS Margin small", "ls-margin-small.template";
    /// a wide storyboard frame over rules
    LandscapeOneStoryboard = "LS One storyboard", "ls-one-storyboard.template";
    /// a tall storyboard frame beside rules
    LandscapeOneStoryboard2 = "LS One storyboard 2", "ls-one-storyboard-2.template";
    /// three piano grand staves, two staves of five lines 27 pixels apart joined by a
    /// brace
    LandscapePianoSheetLarge = "LS Piano sheet large", "ls-piano-sheet-large.template";
    /// three piano grand staves, two staves of five lines 22 pixels apart joined by a
    /// brace
    LandscapePianoSheetMedium = "LS Piano sheet medium", "ls-piano-sheet-medium.template";
    /// four piano grand staves, two staves of five lines 18 pixels apart joined by a
    /// brace
    LandscapePianoSheetSmall = "LS Piano sheet small", "ls-piano-sheet-small.template";
    /// storyboard frames two across, each over eight rules
    LandscapeTwoStoryboards = "LS Two storyboards", "ls-two-storyboards.template";
    /// a week planner: a column for each day, Monday to Sunday, under a Week heading
    LandscapeWeek = "LS Week", "ls-week.template";
    /// a week planner: a column for each day, Sunday to Saturday, under a Week heading
    LandscapeWeekUs = "LS Week US", "ls-week-us.template";
}

impl Paper {
    /// rmapi's version of this paper, as a template to lay out
    ///
    /// It draws what the tablet exports for the paper on the reMarkable 2's, the Paper Pro's
    /// and the Paper Pro Move's pages, in upright and landscape notebooks alike, each built as
    /// the tablet evidently builds it from the page's size.
    #[must_use]
    #[expect(
        clippy::expect_used,
        clippy::missing_panics_doc,
        reason = "each paper's file is a constant, and a test parses every one"
    )]
    pub fn template(self) -> Template {
        Template::parse(self.written().as_bytes(), 0).expect("a built-in paper's file parses")
    }
}
