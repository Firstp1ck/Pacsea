//! Session choices and the independent country picker draft.
use crate::logic::mirror_countries::{COUNTRIES, lookup};
use ratatui::layout::Rect;

/// Country scope. An empty list is an unfinished edit, never implicit global consent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    /// Allow mirrors from any country.
    #[default]
    Worldwide,
    /// Selected names in configuration order, including custom entries.
    Countries(Vec<String>),
}

impl Scope {
    /// What: Restore a complete settings value.
    /// Inputs: Comma-separated country names or codes.
    /// Output: The corresponding scope.
    /// Details: Unknown names survive round trips. Explicit countries take precedence over a mixed Worldwide token.
    #[must_use]
    pub fn parse(csv: &str) -> Self {
        let mut names = Vec::new();
        for token in csv
            .split(',')
            .map(str::trim)
            .filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case("Worldwide"))
        {
            let name = lookup(token).map_or(token, |(_, n)| n);
            if !names.iter().any(|s: &String| s.eq_ignore_ascii_case(name)) {
                names.push(name.to_owned());
            }
        }
        if names.is_empty() {
            Self::Worldwide
        } else {
            Self::Countries(names)
        }
    }

    /// Selected entries in stable order.
    #[must_use]
    pub fn names(&self) -> &[String] {
        match self {
            Self::Worldwide => &[],
            Self::Countries(names) => names,
        }
    }

    /// Value shared by the update command and the optional settings save.
    #[must_use]
    pub fn csv(&self) -> String {
        match self {
            Self::Worldwide => "Worldwide".into(),
            Self::Countries(names) => names.join(", "),
        }
    }

    /// Whether the draft can replace the session selection.
    pub(crate) const fn valid(&self) -> bool {
        !matches!(self,Self::Countries(names) if names.is_empty())
    }
}

/// Mirror tool selected by the distribution's update command.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Provider {
    /// Rank the latest HTTPS mirrors.
    #[default]
    Reflector,
    /// Only fasttrack takes a count.
    Manjaro,
    /// Country filtering requires rate-mirrors 0.33 or newer.
    Artix,
}

impl Provider {
    /// Resolve the same distribution used by the shell command, once at dialog open.
    pub(crate) fn detect() -> Self {
        let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
        if release.contains("Manjaro") {
            Self::Manjaro
        } else if release.contains("Artix") {
            Self::Artix
        } else {
            Self::Reflector
        }
    }

    /// Tool used for these country filters.
    pub(crate) const fn tool(self) -> &'static str {
        match self {
            Self::Reflector => "Reflector",
            Self::Artix => "rate-mirrors",
            Self::Manjaro => "pacman-mirrors",
        }
    }
}

/// Click targets recorded from the actual terminal layout.
#[derive(Clone, Debug)]
pub(crate) enum Hit {
    /// A checkbox in the parent dialog.
    Toggle(usize),
    /// Open the country picker or change Pacman sync mode.
    Edit(usize),
    /// Adjust the number of mirrors.
    Count(i16),
    /// Edit the filter.
    Search,
    /// Toggle the currently highlighted entry.
    Current,
    /// Toggle a specific country, including a custom entry.
    Country(String),
    /// Select global ranking.
    Worldwide,
    /// Switch between all and selected entries.
    Selected,
    /// Apply the draft.
    Apply,
    /// Return to the previous view.
    Back,
}

/// Mirror preferences for this update, separate from completed settings writes.
#[derive(Clone, Debug, Default)]
pub struct Mirrors {
    /// Current run's filter.
    pub scope: Scope,
    /// Opt-in to saving after the refresh.
    pub remember: bool,
    /// Picker is present only while editing.
    pub(crate) picker: Option<Box<Picker>>,
    /// Detected once, outside rendering.
    pub(crate) provider: Provider,
    /// Current frame's interactive areas.
    pub(crate) hits: Vec<(Rect, Hit)>,
}

impl Mirrors {
    /// Initialize one session without changing any settings.
    #[must_use]
    pub fn new(csv: &str) -> Self {
        Self {
            scope: Scope::parse(csv),
            provider: Provider::detect(),
            ..Self::default()
        }
    }

    /// Regional Manjaro ranking ignores the fasttrack count.
    pub(crate) fn uses_count(&self) -> bool {
        self.provider != Provider::Manjaro || self.scope == Scope::Worldwide
    }

    /// Start editing the current run's choices in isolation.
    pub(crate) fn open(&mut self) {
        self.picker = Some(Box::new(Picker::new(self.scope.clone())));
        self.hits.clear();
    }
}

/// Index zero is reserved for Worldwide. Country rows start at one.
#[derive(Clone, Debug)]
pub(crate) struct Picker {
    /// Unsaved country selection.
    pub draft: Scope,
    /// Input text, independent of navigation.
    pub query: String,
    /// Enter toggles a match while editing, otherwise it applies.
    pub editing: bool,
    /// Limit the list to selected entries.
    pub selected_only: bool,
    /// Row with keyboard focus.
    pub row: usize,
    /// Number of rows on the last rendered page.
    pub page: usize,
    /// Catalog extended with previously configured unknown countries.
    entries: Vec<String>,
    /// Prior regional draft, restored by toggling Worldwide again.
    regional: Vec<String>,
}

impl Picker {
    /// What: Build an offline catalog plus configured custom entries.
    /// Inputs: The dialog's current scope.
    /// Output: A draft focused on the first saved country or Worldwide.
    /// Details: Removing a custom entry leaves it available to reselect.
    fn new(draft: Scope) -> Self {
        let mut entries = COUNTRIES.iter().map(|p| p.1.to_owned()).collect::<Vec<_>>();
        entries.extend(
            draft
                .names()
                .iter()
                .filter(|n| lookup(n).is_none())
                .cloned(),
        );
        let row = draft
            .names()
            .first()
            .and_then(|n| entries.iter().position(|s| s == n))
            .map_or(0, |i| i + 1);
        Self {
            draft,
            entries,
            query: String::new(),
            editing: false,
            selected_only: false,
            row,
            page: 7,
            regional: Vec::new(),
        }
    }

    /// Number of country rows including custom entries.
    pub const fn total(&self) -> usize {
        self.entries.len()
    }

    /// Artix filtering requires a known code for each country.
    pub fn unsupported(&self, provider: Provider) -> bool {
        provider == Provider::Artix && self.draft.names().iter().any(|name| lookup(name).is_none())
    }

    /// What: Filter without altering the saved order.
    /// Inputs: Current query and selected-only mode.
    /// Output: Visible entries with an exact country code first.
    /// Details: Other substring matches remain available, e.g. Chile after CH.
    pub fn matches(&self) -> Vec<&String> {
        let query = self.query.trim().to_lowercase();
        let exact = lookup(&query).map(|p| p.1);
        let mut rows = Vec::new();
        for name in &self.entries {
            if self.selected_only && !self.draft.names().contains(name) {
                continue;
            }
            if Some(name.as_str()) == exact {
                rows.insert(0, name);
            } else if query.is_empty() || name.to_lowercase().contains(&query) {
                rows.push(name);
            }
        }
        rows
    }

    /// Start or refine a query, keeping the caret visible even with no matches.
    pub fn filter(&mut self, key: Option<char>) {
        if let Some(c) = key {
            if !self.editing {
                self.query.clear();
            }
            if c != '/' && self.query.chars().count() < 64 {
                self.query.push(c);
            }
        } else {
            self.query.pop();
        }
        self.editing = true;
        self.row = 1;
    }

    /// Move focus from search to the first match, or to the permanent Worldwide row.
    pub fn navigate(&mut self, delta: isize) {
        let len = self.matches().len();
        if self.editing {
            if len == 0 {
                return;
            }
            self.row = usize::from(delta > 0);
            self.editing = false;
        } else {
            self.row = self.row.saturating_add_signed(delta).min(len);
        }
    }

    /// Toggle an entry by name so filtering cannot change the selection target.
    pub fn toggle(&mut self, name: String) {
        let mut names = self.draft.names().to_vec();
        if let Some(i) = names.iter().position(|s| s == &name) {
            names.remove(i);
        } else {
            names.push(name);
        }
        self.draft = Scope::Countries(names);
        self.regional.clear();
        self.editing = false;
        if !self.draft.valid() {
            self.selected_only = false;
        }
        let remaining = self.matches().len();
        self.editing = remaining == 0 && !self.query.is_empty();
        self.row = if self.editing {
            1
        } else {
            self.row.min(remaining)
        };
    }

    /// Choose Worldwide explicitly, allowing the previous regional list to be restored.
    pub fn worldwide(&mut self) {
        if let Scope::Countries(names) = &mut self.draft {
            self.regional = std::mem::take(names);
            self.draft = Scope::Worldwide;
        } else if !self.regional.is_empty() {
            self.draft = Scope::Countries(std::mem::take(&mut self.regional));
        }
        self.row = 0;
        self.editing = false;
        self.selected_only = false;
        self.query.clear();
    }

    /// Toggle the highlighted match. An empty search must never switch to Worldwide.
    pub fn toggle_current(&mut self) {
        if self.editing && self.query.trim().is_empty() {
            self.query.clear();
            self.editing = false;
            self.row = usize::from(!self.matches().is_empty());
            return;
        }
        if self.row == 0 && !self.editing {
            self.worldwide();
            return;
        }
        let choice = self
            .matches()
            .get(self.row.saturating_sub(1))
            .copied()
            .cloned();
        if let Some(name) = choice {
            self.toggle(name);
        }
    }

    /// Switch to the selected list or return to all countries.
    pub fn switch_list(&mut self) {
        self.selected_only = !self.selected_only;
        self.query.clear();
        self.editing = false;
        self.row = usize::from(!self.matches().is_empty());
    }

    /// Clear search or selected-only view before dismissing the picker.
    pub fn back(&mut self) -> bool {
        if self.editing || !self.query.is_empty() {
            let current = self
                .row
                .checked_sub(1)
                .and_then(|i| self.matches().get(i).copied().cloned());
            self.query.clear();
            self.editing = false;
            self.row = current
                .and_then(|n| self.matches().iter().position(|s| **s == n))
                .map_or(0, |i| i + 1);
        } else if self.selected_only {
            self.switch_list();
        } else {
            return true;
        }
        false
    }
}
