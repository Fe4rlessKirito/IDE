//! Editor state tests.

use super::*;

fn buffer(text: &str) -> TextBuffer {
    TextBuffer::from_str(text)
}

#[test]
fn inserts_at_multiple_carets() {
    let mut text = buffer("aa\nbb");
    let mut state = EditorState::default();
    state.reset(0);
    assert!(state.add_below(&text));
    state.insert(&mut text, "X");
    assert_eq!(text.text(), "Xaa\nXbb");
    assert_eq!(state.cursors.len(), 2);
}

#[test]
fn backspace_at_multiple_carets() {
    let mut text = buffer("aa\nbb");
    let mut state = EditorState::default();
    state.reset(1);
    assert!(state.add_below(&text));
    state.backspace(&mut text);
    assert_eq!(text.text(), "a\nb");
}

#[test]
fn selection_is_replaced() {
    let mut text = buffer("hello world");
    let mut state = EditorState::default();
    state.set(0, 5);
    state.insert(&mut text, "hi");
    assert_eq!(text.text(), "hi world");
    assert_eq!(state.primary_head(), 2);
}

#[test]
fn moves_by_line_and_word() {
    let text = buffer("one two\nthree");
    assert_eq!(move_index(&text, 0, Motion::WordRight), 4);
    // Down keeps the column: col 2 on line 0 -> col 2 on line 1.
    assert_eq!(move_index(&text, 2, Motion::Down), 10);
    assert_eq!(move_index(&text, 10, Motion::Up), 2);
    // Already on the last line: Down stays put.
    assert_eq!(move_index(&text, 8, Motion::Down), 8);
}

#[test]
fn auto_close_inserts_a_pair_and_sits_between() {
    let mut text = buffer("ab");
    let mut state = EditorState::default();
    state.reset(1);
    if let Some(close) = matching_close("(") {
        state.insert(&mut text, &format!("({close}"));
        state.move_all(&text, Motion::Left, false);
    }
    assert_eq!(text.text(), "a()b");
    assert_eq!(state.primary_head(), 2);
    assert_eq!(matching_close("'"), None);
}

#[test]
fn auto_indent_follows_brackets() {
    let text = buffer("    if x {\n");
    // Right after the `{`.
    assert_eq!(auto_indent(&text, 10), "        ");
    let plain = buffer("    let x = 1;\n");
    assert_eq!(auto_indent(&plain, 14), "    ");
}

#[test]
fn add_below_rejects_duplicates_and_last_line() {
    let text = buffer("a\nb");
    let mut state = EditorState::default();
    state.reset(0);
    assert!(state.add_below(&text));
    assert!(!state.add_below(&text)); // line 2 is the last line
}

#[test]
fn drag_selects_from_the_anchor() {
    let mut state = EditorState::default();
    state.begin_drag(2);
    // Each drag frame extends from the fixed anchor, not a moving caret.
    state.drag_to(5);
    assert_eq!(state.primary_anchor(), 2);
    assert_eq!(state.primary_head(), 5);
    state.drag_to(1);
    assert_eq!(state.primary_anchor(), 2);
    assert_eq!(state.primary_head(), 1);
    state.end_drag();
    // After the drag, a plain reset clears the anchor.
    state.reset(9);
    assert_eq!(state.primary_anchor(), 9);
    assert_eq!(state.primary_head(), 9);
}

#[test]
fn double_click_selects_the_word() {
    let text = buffer("let value = compute(42);");
    let mut state = EditorState::default();
    state.select_word(&text, 5); // inside `value`
    assert_eq!(state.selected_text(&text), "value");
    state.select_word(&text, 15); // inside `compute`
    assert_eq!(state.selected_text(&text), "compute");
    // On punctuation, selects the run of non-word characters.
    state.select_word(&text, 11);
    assert_eq!(state.selected_text(&text), " = ");
}

#[test]
fn scrollbar_maps_track_to_offset() {
    // Track from y=10 to y=110, thumb 20 -> travel 80, content scrolls 400.
    let (track_top, thumb_h, travel, max_scroll) = (10.0_f32, 20.0, 80.0, 400.0);
    // Pointer at the very top maps to the top.
    assert_eq!(
        scroll_from_track(track_top, track_top, thumb_h, travel, max_scroll),
        0.0
    );
    // Pointer at the very bottom maps to the bottom.
    assert_eq!(
        scroll_from_track(
            track_top + travel + thumb_h,
            track_top,
            thumb_h,
            travel,
            max_scroll
        ),
        max_scroll
    );
    // Pointer at the middle maps to roughly the middle.
    let mid = scroll_from_track(
        track_top + thumb_h * 0.5 + travel * 0.5,
        track_top,
        thumb_h,
        travel,
        max_scroll,
    );
    assert!((mid - max_scroll / 2.0).abs() < 1.0, "{mid}");
    // No travel (content fits) yields zero.
    assert_eq!(scroll_from_track(50.0, 10.0, 20.0, 0.0, 400.0), 0.0);
}

#[test]
fn scrollbar_thumb_tracks_the_offset() {
    // At the top the thumb sits at the track top; at the bottom, at the end.
    assert_eq!(thumb_top(0.0, 400.0, 80.0, 10.0), 10.0);
    assert_eq!(thumb_top(400.0, 400.0, 80.0, 10.0), 90.0);
    // Mid scroll is halfway along the travel.
    assert_eq!(thumb_top(200.0, 400.0, 80.0, 10.0), 50.0);
    // Degenerate cases clamp to the top.
    assert_eq!(thumb_top(100.0, 0.0, 80.0, 10.0), 10.0);
    assert_eq!(thumb_top(100.0, 400.0, 0.0, 10.0), 10.0);
}

#[test]
fn triple_click_selects_the_whole_line() {
    let text = buffer("first\nsecond\") ;\nthird");
    let mut state = EditorState::default();
    state.select_line(&text, 8); // inside `second`
    assert_eq!(state.selected_text(&text), "second\") ;\n");
    state.select_line(&text, 3); // inside `first`
    assert_eq!(state.selected_text(&text), "first\n");
    // The last line has no trailing newline.
    state.select_line(&text, text.len_chars());
    assert_eq!(state.selected_text(&text), "third");
}

#[test]
fn bracket_pairs_are_nesting_aware() {
    let text = buffer("f(a[1](b))");
    // Caret just after the opening `(` -> matches the outer `)`.
    let (a, b) = bracket_pair(&text, 2).unwrap();
    assert_eq!(text.char_at(a), Some('('));
    assert_eq!(b, 9);
    // Caret after the final `)` -> matches backwards to the outer `(`.
    let (a, b) = bracket_pair(&text, 10).unwrap();
    assert_eq!(a, 9);
    assert_eq!(b, 1);
    assert_eq!(text.char_at(b), Some('('));
    // A caret not next to a bracket yields None.
    assert!(bracket_pair(&text, 0).is_none());
    // Unbalanced brackets yield None.
    let broken = buffer("(a");
    assert!(bracket_pair(&broken, 1).is_none());
}

#[test]
fn undo_and_redo_a_single_insert() {
    let mut text = TextBuffer::new();
    let mut state = EditorState::default();
    state.reset(0);
    state.insert(&mut text, "abc");
    assert_eq!(text.text(), "abc");
    assert!(state.undo(&mut text));
    assert_eq!(text.text(), "");
    assert!(state.redo(&mut text));
    assert_eq!(text.text(), "abc");
}

#[test]
fn typing_coalesces_into_one_undo_group() {
    let mut text = TextBuffer::new();
    let mut state = EditorState::default();
    state.reset(0);
    state.insert(&mut text, "h");
    state.insert(&mut text, "i");
    assert_eq!(text.text(), "hi");
    assert!(state.undo(&mut text));
    assert_eq!(text.text(), "");
}

#[test]
fn motion_breaks_typing_coalescing() {
    let mut text = buffer("ab");
    let mut state = EditorState::default();
    state.reset(2);
    state.insert(&mut text, "c");
    state.move_all(&text, Motion::Left, false);
    state.insert(&mut text, "d");
    assert_eq!(text.text(), "abdc");
    assert!(state.undo(&mut text));
    assert_eq!(text.text(), "abc");
    assert!(state.undo(&mut text));
    assert_eq!(text.text(), "ab");
}

#[test]
fn multi_caret_edit_is_one_undo_group() {
    let mut text = buffer("aa\nbb");
    let mut state = EditorState::default();
    state.reset(0);
    assert!(state.add_below(&text));
    state.insert(&mut text, "X");
    assert_eq!(text.text(), "Xaa\nXbb");
    assert!(state.undo(&mut text));
    assert_eq!(text.text(), "aa\nbb");
    assert_eq!(state.cursors.len(), 2);
    assert!(state.redo(&mut text));
    assert_eq!(text.text(), "Xaa\nXbb");
}

#[test]
fn selection_replacement_undoes() {
    let mut text = buffer("hello world");
    let mut state = EditorState::default();
    state.set(6, 11);
    state.insert(&mut text, "rust");
    assert_eq!(text.text(), "hello rust");
    assert!(state.undo(&mut text));
    assert_eq!(text.text(), "hello world");
}

#[test]
fn selected_text_and_cut() {
    let mut text = buffer("hello world");
    let mut state = EditorState::default();
    state.set(0, 5);
    assert_eq!(state.selected_text(&text), "hello");
    state.delete_selections(&mut text);
    assert_eq!(text.text(), " world");
    assert!(state.undo(&mut text));
    assert_eq!(text.text(), "hello world");
}
