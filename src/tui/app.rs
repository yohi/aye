use super::{
    agents::{self, Entry, GroupKey},
    body_height, overview, resources,
};
use crate::{
    collect::agents::Agent,
    store::Snapshot,
    view::{Row, agent_rows},
};
use ratatui::{
    crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    layout::Rect,
};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AgentView {
    #[default]
    Agent,
    Process,
    Project,
    Worktree,
    Container,
}

impl AgentView {
    fn next(self) -> Self {
        match self {
            Self::Agent => Self::Process,
            Self::Process => Self::Project,
            Self::Project => Self::Worktree,
            Self::Worktree => Self::Container,
            Self::Container => Self::Agent,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AgentSort {
    #[default]
    Cpu,
    Memory,
    Name,
    Project,
}

impl AgentSort {
    fn next(self) -> Self {
        match self {
            Self::Cpu => Self::Memory,
            Self::Memory => Self::Name,
            Self::Name => Self::Project,
            Self::Project => Self::Cpu,
        }
    }
}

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
    Group(GroupKey),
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
    pub group_detail: Option<GroupKey>,
    /// 端末の行数。行で送る画面が、末尾より先へ進まないために使う。0は不明
    pub terminal_height: u16,
    /// 端末の幅。Overviewの高さを求めるために使う。0は不明で、縦積みとみなす
    pub terminal_width: u16,
    /// Agent画面の見せ方と並び順
    pub agent_view: AgentView,
    pub agent_sort: AgentSort,
    /// Agent一覧の文字列フィルター
    pub filter: String,
    pub filtering: bool,
}

impl App {
    /// sには最後に描いたものを渡す。利用者が見ていない行を開かないため
    pub fn on_key(&mut self, key: KeyEvent, s: &Snapshot) -> Action {
        if key.kind == KeyEventKind::Release {
            return Action::None;
        }
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return Action::Quit;
        }
        if self.filtering {
            match key.code {
                KeyCode::Enter => self.filtering = false,
                KeyCode::Esc => {
                    self.filter.clear();
                    self.filtering = false;
                }
                KeyCode::Backspace => {
                    self.filter.pop();
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.filter.push(c);
                }
                _ => {}
            }
            self.clamp(s);
            return Action::None;
        }
        match key.code {
            KeyCode::Char('q') => return Action::Quit,
            KeyCode::Char('h') | KeyCode::Left => self.step(SCREENS.len() - 1),
            KeyCode::Char('l') | KeyCode::Right => self.step(1),
            KeyCode::Char('j') => {
                self.clamp(s);
                let first = usize::from(self.scrolls_lines(s));
                self.select(s, Some(self.selected.map_or(first, |i| i + 1)));
            }
            KeyCode::Char('k') => {
                self.clamp(s);
                self.select(s, self.selected.map(|i| i.saturating_sub(1)));
            }
            KeyCode::Char('v') if self.screen == Screen::Agents => {
                self.agent_view = self.agent_view.next();
                self.detail = None;
                self.group_detail = None;
                self.deselect();
            }
            KeyCode::Char('s') if self.screen == Screen::Agents => {
                self.agent_sort = self.agent_sort.next();
                self.clamp(s);
            }
            KeyCode::Char('/') if self.screen == Screen::Agents => {
                self.filtering = true;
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
            .is_some_and(|key| agents::find_agent(s, key).is_none())
        {
            self.detail = None;
            self.deselect();
        }
        if self
            .group_detail
            .is_some_and(|key| agents::find_group(s, key).is_none())
        {
            self.group_detail = None;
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
        self.group_detail = None;
        self.deselect();
    }

    fn deselect(&mut self) {
        self.selected = None;
        self.target = None;
    }

    /// 範囲内に収め、行を選ぶ画面ではその行が指すものを覚える
    fn select(&mut self, s: &Snapshot, index: Option<usize>) {
        if self.scrolls_lines(s) {
            self.selected = index.map(|i| i.min(self.last_top(s)));
            return;
        }
        let mut rows = self.rows(s);
        let last = rows.len().checked_sub(1);
        self.selected = index.and_then(|i| Some(i.min(last?)));
        self.target = self.selected.map(|i| rows.swap_remove(i));
    }

    /// 詳細は閉じて元の行に戻る。それ以外はOverviewへ
    fn back(&mut self, s: &Snapshot) {
        let opened = self
            .detail
            .take()
            .map(Target::Agent)
            .or_else(|| self.group_detail.take().map(Target::Group));
        match opened {
            Some(target) => {
                let index = self.rows(s).iter().position(|row| *row == target);
                self.select(s, index);
            }
            None => self.go(Screen::Overview),
        }
    }

    /// 選択行が無く、↑↓で内容を1行ずつ送る
    fn scrolls_lines(&self, s: &Snapshot) -> bool {
        self.detail.is_some()
            || self.group_detail.is_some()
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
            (Screen::Agents, Target::Group(key)) => {
                self.group_detail = Some(key);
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
            Screen::Agents => agents::entries(
                s,
                &self.expanded,
                self.agent_view,
                self.agent_sort,
                &self.filter,
            )
            .iter()
            .map(|entry| match entry {
                Entry::Top(row) => top(row),
                Entry::Child(a) | Entry::Unknown(a) => agent(a),
                Entry::Group(group) => Target::Group(group.key),
            })
            .collect(),
            Screen::Llms => models.collect(),
            Screen::System | Screen::Resources => Vec::new(),
        }
    }

    /// 最後の1画面分より先へは送らない
    fn last_top(&self, s: &Snapshot) -> usize {
        let detail = self.detail.and_then(|key| agents::find_agent(s, key));
        let height = body_height(
            self.terminal_width,
            self.terminal_height,
            self.screen,
            !s.alerts.is_empty(),
        );
        let area = Rect::new(0, 0, self.terminal_width, height);
        let group = self.group_detail.and_then(|key| agents::find_group(s, key));
        let [_, detail_area] = agents::detail_regions(area, detail.is_some() || group.is_some());
        let lines = match (detail, group, self.screen) {
            (Some(agent), _, _) => agents::detail_page(detail_area, s, agent).height(),
            (_, Some(group), _) => agents::group_page(detail_area, &group).height(),
            (_, _, Screen::System) => resources::system_page(area, s).height(),
            (_, _, Screen::Resources) => {
                resources::resources_page(area, s, &Default::default(), 0).height()
            }
            (_, _, Screen::Overview) => overview::content_height(s, self.terminal_width),
            (_, _, Screen::Agents | Screen::Llms) => 0,
        };
        lines.saturating_sub(usize::from(height).max(1))
    }
}
