use super::{
    overview,
    screens::{self, Entry},
};
use crate::{
    collect::agents::Agent,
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

/// 選択した行が指すもの。並び替わっても同じものを追うために使う
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// (pid, start_ticks)
    Agent((u32, u64)),
    /// コンテナID
    Container(String),
    /// モデル名
    Model(String),
}

#[derive(Clone, Debug, Default)]
pub struct App {
    pub screen: Screen,
    /// targetの行の位置。画面を移るとNoneに戻る。行で送る画面では、先頭行の位置
    pub selected: Option<usize>,
    /// 選択中のもの。行で送る画面ではNone
    pub target: Option<Target>,
    /// 内訳を開いたコンテナID
    pub expanded: BTreeSet<String>,
    /// 詳細を開いたAgentの(pid, start_ticks)
    pub detail: Option<(u32, u64)>,
    /// 端末の行数。行で送る画面が、末尾より先へ進まないために使う。0は不明
    pub terminal_height: u16,
    /// 端末の幅。Overviewの高さを求めるために使う。0は不明で、縦積みとみなす
    pub terminal_width: u16,
}

impl App {
    /// sには最後に描いたものを渡す。利用者が見ていない行を開かないため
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
                self.clamp(s);
                // 先頭行を動かす画面では、最初の1回から1行動かす
                let first = usize::from(self.scrolls_lines(s));
                self.select(s, Some(self.selected.map_or(first, |i| i + 1)));
            }
            KeyCode::Up => {
                // 直前に端末の高さが変わっていても、今の位置から1行戻る
                self.clamp(s);
                self.select(s, self.selected.map(|i| i.saturating_sub(1)));
            }
            KeyCode::Enter => self.open(s),
            KeyCode::Esc => self.back(s),
            _ => {}
        }
        Action::None
    }

    /// 描画の前に毎回呼ぶ。選択したものが並び替わっていれば追い、消えていれば近くの行に移る
    pub fn clamp(&mut self, s: &Snapshot) {
        if self
            .detail
            .is_some_and(|key| screens::find_agent(s, key).is_none())
        {
            self.detail = None;
            self.deselect();
        }
        // 行を選ぶ画面と行で送る画面が入れ替わったら、selectedの意味が変わるので引き継がない
        if self.scrolls_lines(s) == self.target.is_some() {
            self.deselect();
        }
        let rows = self.rows(s);
        let index = match (&self.target, self.selected) {
            // 同じ名前が並んでいても、今の行が合っていれば動かさない
            (Some(target), Some(i)) if rows.get(i) != Some(target) => {
                rows.iter().position(|row| row == target).or(Some(i))
            }
            (_, selected) => selected,
        };
        self.select(s, index);
    }

    fn go(&mut self, screen: Screen) {
        self.screen = screen;
        self.detail = None;
        self.deselect();
    }

    fn deselect(&mut self) {
        self.selected = None;
        self.target = None;
    }

    /// 範囲内に収め、行を選ぶ画面ではその行が指すものを覚える
    fn select(&mut self, s: &Snapshot, index: Option<usize>) {
        if self.scrolls_lines(s) {
            let last = self.tops(s) - 1;
            self.selected = index.map(|i| i.min(last));
            return;
        }
        let mut rows = self.rows(s);
        let last = rows.len().checked_sub(1);
        self.selected = index.and_then(|i| Some(i.min(last?)));
        self.target = self.selected.map(|i| rows.swap_remove(i));
    }

    /// 詳細は閉じて元の行に戻る。それ以外はOverviewへ
    fn back(&mut self, s: &Snapshot) {
        match self.detail.take() {
            Some(key) => {
                let target = Target::Agent(key);
                let index = self.rows(s).iter().position(|row| *row == target);
                self.select(s, index);
            }
            None => self.go(Screen::Overview),
        }
    }

    /// 選択行が無く、↑↓で内容を1行ずつ送る
    fn scrolls_lines(&self, s: &Snapshot) -> bool {
        self.detail.is_some()
            || match self.screen {
                Screen::System | Screen::Resources => true,
                Screen::Overview => self.rows(s).is_empty(),
                Screen::Agents | Screen::Llms => false,
            }
    }

    fn step(&mut self, by: usize) {
        let current = SCREENS.iter().position(|s| *s == self.screen);
        self.go(SCREENS[(current.unwrap_or_default() + by) % SCREENS.len()]);
    }

    fn open(&mut self, s: &Snapshot) {
        self.clamp(s);
        let Some(target) = self.target.clone() else {
            return;
        };
        match (self.screen, target) {
            (Screen::Overview, Target::Model(_)) => self.go(Screen::Llms),
            (Screen::Overview, _) => self.go(Screen::Agents),
            (Screen::Agents, Target::Container(id)) => {
                if !self.expanded.remove(&id) {
                    self.expanded.insert(id);
                }
            }
            (Screen::Agents, Target::Agent(key)) => {
                self.detail = Some(key);
                self.deselect();
            }
            _ => {}
        }
    }

    /// 選択できる行が指すもの。OverviewではAGENTSに続けてLLMSの行
    fn rows(&self, s: &Snapshot) -> Vec<Target> {
        let agent = |a: &Agent| Target::Agent((a.pid, a.start_ticks));
        let top = |row: &Row| match row {
            Row::Agent(a) => agent(a),
            Row::Container { id, .. } => Target::Container(id.to_string()),
        };
        let models = s.ollama.value.iter().flatten();
        let models = models.map(|m| Target::Model(m.name.clone()));
        match self.screen {
            Screen::Overview => agent_rows(s).iter().map(top).chain(models).collect(),
            Screen::Agents => screens::entries(s, &self.expanded)
                .iter()
                .map(|entry| match entry {
                    Entry::Top(row) => top(row),
                    Entry::Child(a) => agent(a),
                })
                .collect(),
            Screen::Llms => models.collect(),
            Screen::System | Screen::Resources => Vec::new(),
        }
    }

    /// 行で送る画面で、先頭行に指定できる位置の数。最後の1画面分より先へは送らない
    fn tops(&self, s: &Snapshot) -> usize {
        let detail = self.detail.and_then(|key| screens::find_agent(s, key));
        let lines = match (detail, self.screen) {
            (Some(agent), _) => screens::detail_lines(s, agent, 0).len(),
            (None, Screen::System) => screens::system_lines(s, 0).len(),
            (None, Screen::Resources) => {
                screens::resource_lines(s, &Default::default(), 0, 0).len()
            }
            (None, Screen::Overview) => overview::content_height(s, self.terminal_width),
            (None, Screen::Agents | Screen::Llms) => 0,
        };
        // 見出しの1行と、警告があればその1行を除く
        let other = 1 + u16::from(!s.alerts.is_empty());
        let body = usize::from(self.terminal_height.saturating_sub(other)).max(1);
        lines.saturating_sub(body) + 1
    }
}
