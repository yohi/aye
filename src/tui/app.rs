use crate::{store::Snapshot, view::agent_rows};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Screen {
    #[default]
    Overview,
    System,
    Resources,
    Agents,
    Llms,
}

/// 数字キーとTabの順
const SCREENS: [Screen; 5] = [
    Screen::Overview,
    Screen::System,
    Screen::Resources,
    Screen::Agents,
    Screen::Llms,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    None,
    Quit,
}

#[derive(Clone, Debug, Default)]
pub struct App {
    pub screen: Screen,
    /// 画面を移るとNoneに戻る
    pub selected: Option<usize>,
    /// 内訳を開いたコンテナID
    pub expanded: BTreeSet<String>,
    /// 詳細を開いたAgentの(pid, start_ticks)
    pub detail: Option<(u32, u64)>,
}

impl App {
    pub fn on_key(&mut self, key: KeyEvent, s: &Snapshot) -> Action {
        if key.kind == KeyEventKind::Release {
            return Action::None;
        }
        match key.code {
            KeyCode::Char('q') => return Action::Quit,
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return Action::Quit;
            }
            KeyCode::Char(c @ '1'..='5') => self.go(SCREENS[c as usize - '1' as usize]),
            KeyCode::Tab => self.step(1),
            KeyCode::BackTab => self.step(SCREENS.len() - 1),
            KeyCode::Down => {
                self.selected = Some(self.selected.map_or(0, |i| i + 1));
                self.clamp(s);
            }
            KeyCode::Up => self.selected = self.selected.map(|i| i.saturating_sub(1)),
            KeyCode::Enter => self.open(s),
            KeyCode::Esc => self.go(Screen::Overview),
            _ => {}
        }
        Action::None
    }

    /// 描画の前に毎回呼ぶ
    pub fn clamp(&mut self, s: &Snapshot) {
        let last = self.selectable(s).checked_sub(1);
        self.selected = self.selected.and_then(|i| last.map(|last| i.min(last)));
    }

    fn go(&mut self, screen: Screen) {
        self.screen = screen;
        self.selected = None;
    }

    fn step(&mut self, by: usize) {
        let current = SCREENS.iter().position(|s| *s == self.screen);
        self.go(SCREENS[(current.unwrap_or_default() + by) % SCREENS.len()]);
    }

    fn open(&mut self, s: &Snapshot) {
        if let (Screen::Overview, Some(i)) = (self.screen, self.selected) {
            self.go(if i < agent_rows(s).len() {
                Screen::Agents
            } else {
                Screen::Llms
            });
        }
    }

    /// 選択できる行の数。OverviewではAGENTSに続けてLLMSの行
    fn selectable(&self, s: &Snapshot) -> usize {
        let models = s.ollama.value.as_ref().map_or(0, Vec::len);
        match self.screen {
            Screen::Overview => agent_rows(s).len() + models,
            Screen::Agents => agent_rows(s).len(),
            Screen::Llms => models,
            Screen::System | Screen::Resources => 0,
        }
    }
}
