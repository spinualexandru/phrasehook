use rune::{Env, Key, KeyEvent, Mods, ResizeEdge, Runtime};

use super::*;

fn runtime(state: State) -> Runtime<State> {
    let mut rt = Runtime::new(state, view, theme::WINDOW, Env::default());
    rt.frame(0.0);
    rt
}

fn press(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} is mounted"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
}

fn key(rt: &mut Runtime<State>, key: Key) {
    rt.key(KeyEvent {
        key,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
}

fn rect(rt: &Runtime<State>, key: &str) -> [f32; 4] {
    rt.presented(key)
        .unwrap_or_else(|| panic!("{key} is presented"))
        .0
}

#[test]
fn opens_on_phrases_laid_out_as_designed() {
    let rt = runtime(State::demo(Page::default()));
    assert_eq!(rt.state.page, Page::Phrases);
    assert_eq!(rect(&rt, "nav-general"), [15.0, 88.0, 195.0, 25.0]);
    assert_eq!(rect(&rt, "nav-phrases"), [15.0, 118.0, 195.0, 25.0]);
    assert_eq!(rect(&rt, "nav-labs"), [15.0, 148.0, 195.0, 25.0]);
    assert_eq!(rect(&rt, "panel"), [229.0, 8.0, 526.0, 516.0]);
}

#[test]
fn pressing_a_row_opens_its_page() {
    let mut rt = runtime(State::demo(Page::Phrases));
    press(&mut rt, "nav-labs");
    assert_eq!(rt.state.page, Page::Labs);
    press(&mut rt, "nav-general");
    assert_eq!(rt.state.page, Page::General);
}

#[test]
fn arrows_rove_the_rows_and_space_opens_the_focused_one() {
    let mut rt = runtime(State::demo(Page::Phrases));
    key(&mut rt, Key::Tab);
    assert_eq!(rt.presented_focus_key(), Some("nav-phrases"));
    key(&mut rt, Key::Down);
    assert_eq!(rt.presented_focus_key(), Some("nav-labs"));
    assert_eq!(rt.state.page, Page::Phrases, "focus alone opens nothing");
    key(&mut rt, Key::Text(" ".into()));
    assert_eq!(rt.state.page, Page::Labs);
}

#[test]
fn the_panel_takes_the_room_a_larger_window_adds() {
    let mut rt = Runtime::new(
        State::demo(Page::Phrases),
        view,
        (1000.0, 700.0),
        Env::default(),
    );
    rt.frame(0.0);
    assert_eq!(rect(&rt, "panel"), [229.0, 8.0, 763.0, 684.0]);
    assert_eq!(rect(&rt, "nav-phrases"), [15.0, 118.0, 195.0, 25.0]);
}

#[test]
fn the_window_edges_resize_it() {
    let mut rt = runtime(State::demo(Page::Phrases));
    let (w, h) = theme::WINDOW;
    rt.pointer_down(w / 2.0, h - 1.0);
    assert_eq!(rt.take_resize_action(), Some(ResizeEdge::South));
    rt.pointer_up(w / 2.0, h - 1.0);
    rt.pointer_down(w - 2.0, h - 2.0);
    assert_eq!(rt.take_resize_action(), Some(ResizeEdge::SouthEast));
}
