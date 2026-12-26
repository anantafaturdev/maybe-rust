//! The choices in forms, in the order in which they are shown. Each line of a list is a value and its label.

pub const LANGUAGES: Options = Options(include_str!("../data/languages.tsv"));
pub const COUNTRIES: Options = Options(include_str!("../data/countries.tsv"));
pub const CURRENCIES: Options = Options(include_str!("../data/currencies.tsv"));
pub const THEMES: Options = Options("system\tSystem\nlight\tLight\ndark\tDark");
pub const DATE_FORMATS: Options = Options(
    "%m-%d-%Y\tMM-DD-YYYY\n%d.%m.%Y\tDD.MM.YYYY\n%d-%m-%Y\tDD-MM-YYYY\n%Y-%m-%d\tYYYY-MM-DD\n%d/%m/%Y\tDD/MM/YYYY\n\
     %Y/%m/%d\tYYYY/MM/DD\n%m/%d/%Y\tMM/DD/YYYY\n%e/%m/%Y\tD/MM/YYYY\n%Y.%m.%d\tYYYY.MM.DD",
);
/// The periods that charts can show first.
pub const PERIODS: Options = Options(
    "last_day\tLast Day\ncurrent_week\tCurrent Week\nlast_7_days\tLast 7 Days\ncurrent_month\tCurrent Month\n\
     last_30_days\tLast 30 Days\nlast_90_days\tLast 90 Days\ncurrent_year\tCurrent Year\nlast_365_days\tLast 365 Days\n\
     last_5_years\tLast 5 Years",
);
/// Values, icons and texts of the goals in the first-time setup.
pub const GOALS: [(&str, &str, &str); 8] = [
    (
        "unified_accounts",
        "layers",
        "See all my accounts in one place",
    ),
    ("cashflow", "banknote", "Understand cashflow and expenses"),
    (
        "budgeting",
        "pie-chart",
        "Manage financial plans and budgeting",
    ),
    ("partner", "users", "Manage finances with a partner"),
    ("investments", "area-chart", "Track investments"),
    (
        "ai_insights",
        "bot",
        "Let AI help me understand my finances",
    ),
    (
        "optimization",
        "settings-2",
        "Analyze and optimize accounts",
    ),
    (
        "reduce_stress",
        "frown",
        "Reduce financial stress or anxiety",
    ),
];

pub struct Options(&'static str);

impl Options {
    pub fn iter(&self) -> impl Iterator<Item = (&'static str, &'static str)> {
        self.0.lines().filter_map(|line| line.split_once('\t'))
    }

    pub fn contains(&self, value: &str) -> bool {
        self.iter().any(|(known, _)| known == value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_are_complete() {
        assert_eq!(LANGUAGES.iter().count(), 112);
        assert_eq!(COUNTRIES.iter().count(), 194);
        assert_eq!(CURRENCIES.iter().count(), 179);
        assert_eq!(DATE_FORMATS.iter().count(), 9);
        assert_eq!(
            CURRENCIES.iter().next(),
            Some(("USD", "United States Dollar"))
        );
        assert!(CURRENCIES.contains("IDR") && !CURRENCIES.contains("idr"));
    }
}
