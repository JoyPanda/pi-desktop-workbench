//! Small leaves more than one rendering module needs: the glyph tile, the
//! whitespace-normalized snippet, character capping, and the expand-set toggle.

use std::{cell::RefCell, collections::HashSet, rc::Rc};
use unicode_segmentation::UnicodeSegmentation;
use gpui::{Hsla, Pixels, prelude::*};


/// Whitespace-normalized grapheme snippet
/// (the presentation navigation previews use).
pub(crate) fn snippet(text: &str, max_graphemes: usize) -> String {
    let normalized = crate::app::helpers::one_line(text);
    let mut graphemes = normalized.graphemes(true);
    let head: String = graphemes.by_ref().take(max_graphemes).collect();
    if graphemes.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

pub(crate) fn cap_chars(text: &str, max: usize) -> String {
    if text.chars().count() > max {
        let mut out: String = text.chars().take(max).collect();
        out.push('…');
        out
    } else {
        text.to_string()
    }
}

pub(crate) fn glyph(path: &'static str, size: impl Into<Pixels>, color: Hsla) -> impl IntoElement {
    // The shared icon carries the button hover ink-lift, so every control in
    // the transcript that opts into `BUTTON_GROUP` brightens its glyph.
    crate::app::icon(path, size, color)
}

pub(crate) fn toggle_index(set: &Rc<RefCell<HashSet<usize>>>, ix: usize) {
    let mut set = set.borrow_mut();
    if !set.remove(&ix) {
        set.insert(ix);
    }
}
