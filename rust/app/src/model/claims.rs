//! Finds sentences in which a model says that it saved, changed or deleted something. Only the app knows whether that is
//! true, and says it itself, so such sentences are never passed on.

/// Words for something that happened.
const DONE: [&str; 32] = [
    "saved",
    "added",
    "created",
    "recorded",
    "logged",
    "noted",
    "registered",
    "booked",
    "entered",
    "updated",
    "changed",
    "edited",
    "corrected",
    "modified",
    "adjusted",
    "fixed",
    "renamed",
    "moved",
    "recategorized",
    "deleted",
    "removed",
    "erased",
    "undone",
    "reverted",
    "done",
    "completed",
    // Indonesian
    "disimpan",
    "dicatat",
    "ditambahkan",
    "diubah",
    "diperbarui",
    "dihapus",
];
/// With one of these shortly before it, such a word is about something that the model did.
const BEFORE: [&str; 21] = [
    "i",
    "i've",
    "ive",
    "we",
    "we've",
    "been",
    "was",
    "were",
    "is",
    "are",
    "it's",
    "that's",
    "now",
    "all",
    "successfully",
    "got",
    "sudah",
    "telah",
    "berhasil",
    "saya",
    "sukses",
];
const NOT: [&str; 11] = [
    "not", "nothing", "never", "cannot", "no", "none", "without", "belum", "tidak", "be", "if",
];
const NEAR: usize = 4;

fn is_claim(clause: &str) -> bool {
    let words: Vec<String> = clause
        .split_whitespace()
        .map(|word| {
            let word = word.trim_matches(|c: char| !c.is_alphanumeric());
            word.to_lowercase().replace('\u{2019}', "'")
        })
        .filter(|word| !word.is_empty())
        .collect();
    words.iter().enumerate().any(|(at, word)| {
        let near = words.get(at.saturating_sub(NEAR)..at).unwrap_or_default();
        let is_denied = near
            .iter()
            .any(|word| NOT.contains(&word.as_str()) || word.ends_with("n't"));
        DONE.contains(&word.as_str())
            && !is_denied
            && (at == 0 || near.iter().any(|word| BEFORE.contains(&word.as_str())))
    })
}

fn has_claim(line: &str) -> bool {
    // "Was it saved?" claims nothing.
    line.split_inclusive(['.', '!', '?', ';', ':', ',', '\u{2014}'])
        .any(|clause| !clause.ends_with('?') && is_claim(clause))
}

/// The text without the lines that claim something, and whether there were any.
pub fn without(text: &str) -> (String, bool) {
    let mut has_any = false;
    let mut kept: Vec<&str> = Vec::new();
    for line in text.lines() {
        if has_claim(line) {
            has_any = true;
        } else {
            kept.push(line);
        }
    }
    (kept.join("\n").trim().to_owned(), has_any)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claims_are_found() {
        for text in [
            "Saved: lunch, Rp25.000",
            "✅ Added lunch for Rp25.000 to Cash.",
            "I've saved your lunch.",
            "I’ve just added it",
            "I have now deleted the transaction",
            "Done!",
            "All done.",
            "Your expense has been recorded.",
            "The transaction was successfully updated",
            "No problem, I removed it.",
            "Lunch is now deleted",
            "Makan siang sudah dicatat.",
        ] {
            assert!(without(text).1, "{text}");
        }
    }

    #[test]
    fn answers_are_left_alone() {
        for text in [
            "You spent Rp75.000 today.",
            "Nothing was saved.",
            "I have not deleted anything.",
            "It wasn't saved.",
            "Which account was it saved in?",
            "It can be deleted in the web app.",
            "Your spending changed by 5% compared with last month.",
            "Do you want to delete Lunch?",
            "• 2026-01-02 Lunch: Rp25.000",
        ] {
            assert_eq!(without(text), (text.to_owned(), false));
        }
        assert_eq!(
            without("You spent Rp5.\nI saved lunch."),
            ("You spent Rp5.".into(), true)
        );
    }
}
