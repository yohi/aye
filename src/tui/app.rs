use super::screens::{self, Entry};
use crate::{
    store::Snapshot,
    view::{Row, agent_rows},
};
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
    /// 画面を移るとNoneに戻る。選択行の無い画面と詳細では、先頭行の位置
    pub selected: Option<usize>,
    /// 内訳を開いたコンテナID
    pub expanded: BTreeSet<String>,
    /// 詳細を開いたAgentの(pid, start_ticks)
    pub detail: Option<(u32, u64)>,
    /// 端末の行数。行で送る画面が、末尾より先へ進まないために使う。0は不明
    pub terminal_height: u16,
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
                // 先頭行を動かす画面では、最初の1回から1行動かす
                let first = usize::from(self.scrolls_lines());
                self.selected = Some(self.selected.map_or(first, |i| i + 1));
                self.clamp(s);
            }
            KeyCode::Up => {
                // 直前に端末の高さが変わっていても、今の位置から1行戻る
                self.clamp(s);
                self.selected = self.selected.map(|i| i.saturating_sub(1));
            }
            KeyCode::Enter => self.open(s),
            KeyCode::Esc => self.back(s),
            _ => {}
        }
        Action::None
    }

    /// 描画の前に毎回呼ぶ
    pub fn clamp(&mut self, s: &Snapshot) {
        if self
            .detail
            .is_some_and(|key| screens::find_agent(s, key).is_none())
        {
            self.detail = None;
            self.selected = None;
        }
        let last = self.selectable(s).checked_sub(1);
        self.selected = self.selected.and_then(|i| last.map(|last| i.min(last)));
    }

    fn go(&mut self, screen: Screen) {
        self.screen = screen;
        self.selected = None;
        self.detail = None;
    }

    /// 詳細は閉じて元の行に戻る。それ以外はOverviewへ
    fn back(&mut self, s: &Snapshot) {
        match self.detail.take() {
            Some(key) => {
                self.selected = screens::entries(s, &self.expanded)
                    .iter()
                    .position(|e| e.agent().is_some_and(|a| (a.pid, a.start_ticks) == key));
            }
            None => self.go(Screen::Overview),
        }
    }

    fn scrolls_lines(&self) -> bool {
        matches!(self.screen, Screen::System | Screen::Resources) || self.detail.is_some()
    }

    fn step(&mut self, by: usize) {
        let current = SCREENS.iter().position(|s| *s == self.screen);
        self.go(SCREENS[(current.unwrap_or_default() + by) % SCREENS.len()]);
    }

    fn open(&mut self, s: &Snapshot) {
        let Some(i) = self.selected else { return };
        match self.screen {
            Screen::Overview => self.go(if i < agent_rows(s).len() {
                Screen::Agents
            } else {
                Screen::Llms
            }),
            Screen::Agents if self.detail.is_none() => {
                let entries = screens::entries(s, &self.expanded);
                match entries.get(i) {
                    Some(Entry::Top(Row::Container { id, .. })) => {
                        if !self.expanded.remove(*id) {
                            self.expanded.insert(id.to_string());
                        }
                    }
                    Some(entry) => {
                        self.detail = entry.agent().map(|a| (a.pid, a.start_ticks));
                        self.selected = None;
                    }
                    None => {}
                }
            }
            _ => {}
        }
    }

    /// 先頭行に指定できる位置の数。最後の1画面分より先へは送らない
    fn tops(&self, s: &Snapshot, lines: usize) -> usize {
        // 見出しの1行と、警告があればその1行を除く
        let other = 1 + u16::from(!s.alerts.is_empty());
        let body = usize::from(self.terminal_height.saturating_sub(other)).max(1);
        lines.saturating_sub(body) + 1
    }

    /// 選択できる行の数。OverviewではAGENTSに続けてLLMSの行。
    /// 選択行の無い画面と詳細では、先頭行に指定できる位置の数
    fn selectable(&self, s: &Snapshot) -> usize {
        let models = s.ollama.value.as_ref().map_or(0, Vec::len);
        if let Some(agent) = self.detail.and_then(|key| screens::find_agent(s, key)) {
            return self.tops(s, screens::detail_lines(s, agent, 0).len());
        }
        match self.screen {
            Screen::Overview => agent_rows(s).len() + models,
            Screen::Agents => screens::entries(s, &self.expanded).len(),
            Screen::Llms => models,
            Screen::System => self.tops(s, screens::system_lines(s, 0).len()),
            Screen::Resources => {
                let lines = screens::resource_lines(s, &Default::default(), 0, 0);
                self.tops(s, lines.len())
            }
        }
    }
}
