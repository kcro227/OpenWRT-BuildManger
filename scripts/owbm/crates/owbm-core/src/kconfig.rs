use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tri {
    No = 0,
    Mod = 1,
    Yes = 2,
}

impl Tri {
    pub fn and(self, other: Tri) -> Tri {
        if self <= other { self } else { other }
    }

    pub fn or(self, other: Tri) -> Tri {
        if self >= other { self } else { other }
    }

    pub fn not(self) -> Tri {
        match self {
            Tri::No => Tri::Yes,
            Tri::Mod => Tri::Mod,
            Tri::Yes => Tri::No,
        }
    }

    pub fn clamp_bool(self) -> Tri {
        match self {
            Tri::Mod => Tri::Yes,
            other => other,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Tri::No => "n",
            Tri::Mod => "m",
            Tri::Yes => "y",
        }
    }

    pub fn from_str(s: &str) -> Option<Tri> {
        match s.trim() {
            "n" | "N" => Some(Tri::No),
            "m" | "M" => Some(Tri::Mod),
            "y" | "Y" => Some(Tri::Yes),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KKind {
    Bool,
    Tristate,
    String,
    Int,
    Hex,
    Unknown,
}

impl KKind {
    pub fn as_str(self) -> &'static str {
        match self {
            KKind::Bool => "bool",
            KKind::Tristate => "tristate",
            KKind::String => "string",
            KKind::Int => "int",
            KKind::Hex => "hex",
            KKind::Unknown => "unknown",
        }
    }

    pub fn is_tri(self) -> bool {
        matches!(self, KKind::Bool | KKind::Tristate)
    }

    pub fn is_scalar(self) -> bool {
        matches!(self, KKind::String | KKind::Int | KKind::Hex)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Debug)]
pub enum Expr {
    Const(Tri),
    Str(String),
    Sym(usize),
    Not(Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Cmp(CmpOp, Box<Expr>, Box<Expr>),
}

impl Expr {
    pub fn collect_syms(&self, out: &mut Vec<usize>) {
        match self {
            Expr::Const(_) | Expr::Str(_) => {}
            Expr::Sym(id) => {
                if !out.contains(id) {
                    out.push(*id);
                }
            }
            Expr::Not(e) => e.collect_syms(out),
            Expr::And(a, b) | Expr::Or(a, b) | Expr::Cmp(_, a, b) => {
                a.collect_syms(out);
                b.collect_syms(out);
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct SelectEdge {
    pub target_sym: String,
    pub target: usize,
    pub cond_text: String,
    pub cond: Option<Expr>,
}

#[derive(Clone, Debug)]
pub struct RevEdge {
    pub source: usize,
    pub cond: Option<Expr>,
}

#[derive(Clone, Debug)]
pub struct DefaultRule {
    pub value_text: String,
    pub value_expr: Expr,
    pub cond: Option<Expr>,
}

#[derive(Clone, Debug)]
pub struct RangeRule {
    pub min_text: String,
    pub max_text: String,
    pub cond: Option<Expr>,
}

#[derive(Clone, Debug)]
pub struct KChoice {
    pub id: usize,
    pub title: String,
    pub optional: bool,
    pub cond: Expr,
    pub defaults: Vec<(String, usize, Option<Expr>)>,
    pub members: Vec<usize>,
}

#[derive(Clone, Debug)]
pub struct KMenuInfo {
    pub path: Vec<String>,
    pub title: String,
    pub order: usize,
    pub is_choice: bool,
    pub choice_id: Option<usize>,
    pub cond: Expr,
    pub visible_expr: Expr,
}

#[derive(Clone, Debug)]
pub struct KItem {
    pub symbol: String,
    pub prompt: String,
    pub has_prompt: bool,
    pub kind: KKind,
    pub default_text: String,
    pub depends_text: String,
    pub help: String,
    pub path: Vec<String>,
    pub order: usize,
    pub dir_dep: Expr,
    pub prompt_cond: Expr,
    pub selects: Vec<SelectEdge>,
    pub implies: Vec<SelectEdge>,
    pub rev_selects: Vec<RevEdge>,
    pub rev_implies: Vec<RevEdge>,
    pub defaults: Vec<DefaultRule>,
    pub ranges: Vec<RangeRule>,
    pub choice_id: Option<usize>,
    pub dep_syms: Vec<usize>,
}

#[derive(Clone, Debug)]
pub struct SymState {
    pub visible: Tri,
    pub dir_dep: Tri,
    pub rev_dep: Tri,
    pub tri: Tri,
    pub value: String,
    pub active_selectors: Vec<(usize, Tri)>,
    pub active_impliers: Vec<(usize, Tri)>,
    pub min_tri: Tri,
    pub max_tri: Tri,
    pub locked: bool,
    pub lock_reason: Option<String>,
}

impl Default for SymState {
    fn default() -> Self {
        Self {
            visible: Tri::No,
            dir_dep: Tri::Yes,
            rev_dep: Tri::No,
            tri: Tri::No,
            value: String::new(),
            active_selectors: Vec::new(),
            active_impliers: Vec::new(),
            min_tri: Tri::No,
            max_tri: Tri::Yes,
            locked: false,
            lock_reason: None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct KState {
    pub syms: Vec<SymState>,
    pub choice_active: Vec<Option<usize>>,
    pub values: HashMap<String, String>,
    pub visible: Vec<bool>,
}

#[derive(Clone, Debug, Default)]
pub struct ChangeReport {
    pub changed_entries: Vec<(String, String)>,
    pub auto_enabled: Vec<String>,
    pub auto_disabled: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct KconfigEngine {
    pub items: Vec<KItem>,
    pub menus: Vec<KMenuInfo>,
    pub choices: Vec<KChoice>,
    pub sym_index: HashMap<String, usize>,
    pub modules_sym: Option<usize>,
}

#[derive(Clone)]
struct RawItem {
    symbol: String,
    prompt: String,
    has_prompt: bool,
    kind: KKind,
    default_lines: Vec<(String, String)>, // (expr, cond)
    depends_lines: Vec<String>,
    select_lines: Vec<(String, String)>, // (target, cond)
    imply_lines: Vec<(String, String)>,  // (target, cond)
    range_lines: Vec<(String, String, String)>, // (min, max, cond)
    help: String,
    path: Vec<String>,
    order: usize,
    enclosing_if: Vec<String>,
    enclosing_menu_deps: Vec<String>,
    enclosing_menu_vis: Vec<String>,
    prompt_cond: String,
    choice_id: Option<usize>,
    is_modules_option: bool,
}

#[derive(Clone)]
struct RawMenu {
    path: Vec<String>,
    title: String,
    order: usize,
    is_choice: bool,
    choice_id: Option<usize>,
    conds: Vec<String>,
    visible_conds: Vec<String>,
}

#[derive(Clone)]
struct RawChoice {
    id: usize,
    title: String,
    optional: bool,
    kind: KKind,
    conds: Vec<String>,
    defaults: Vec<(String, String)>, // (sym, cond)
    members: Vec<String>,
}

enum BlockOwner {
    Root,
    Menu(usize),
    Choice(usize, usize), // (choice_id, menu_idx)
    Comment,
}

struct KParse {
    raw_items: Vec<RawItem>,
    raw_menus: Vec<RawMenu>,
    raw_choices: Vec<RawChoice>,
    path_stack: Vec<String>,
    menu_stack: Vec<usize>,
    owner_stack: Vec<BlockOwner>,
    if_stack: Vec<String>,
    choice_stack: Vec<usize>,
    seq: usize,
    seen: HashSet<PathBuf>,
}

impl KParse {
    fn next_order(&mut self) -> usize {
        self.seq += 1;
        self.seq
    }

    fn enclosing_menu_deps(&self) -> Vec<String> {
        let mut out = Vec::new();
        for &mi in &self.menu_stack {
            for c in &self.raw_menus[mi].conds {
                if !c.is_empty() {
                    out.push(c.clone());
                }
            }
        }
        out
    }

    fn enclosing_menu_vis(&self) -> Vec<String> {
        let mut out = Vec::new();
        for &mi in &self.menu_stack {
            for c in &self.raw_menus[mi].visible_conds {
                if !c.is_empty() {
                    out.push(c.clone());
                }
            }
        }
        out
    }
}

impl KconfigEngine {
    pub fn parse(src_root: &Path) -> Result<Self> {
        let root_in = src_root.join("Config.in");
        if !root_in.is_file() {
            anyhow::bail!("{} 不存在", root_in.display());
        }
        let mut st = KParse {
            raw_items: Vec::new(),
            raw_menus: Vec::new(),
            raw_choices: Vec::new(),
            path_stack: Vec::new(),
            menu_stack: Vec::new(),
            owner_stack: vec![BlockOwner::Root],
            if_stack: Vec::new(),
            choice_stack: Vec::new(),
            seq: 0,
            seen: HashSet::new(),
        };
        parse_kcfg_file(src_root, &root_in, &mut st);
        Ok(finalize_parse(st))
    }

    #[allow(dead_code)]
    pub fn sym_id(&self, name: &str) -> Option<usize> {
        self.sym_index.get(name).copied()
    }

    pub fn load_choice_user_from_values(&self, values: &HashMap<String, String>) -> HashMap<usize, usize> {
        let mut out = HashMap::new();
        for ch in &self.choices {
            for &m in &ch.members {
                if let Some(it) = self.items.get(m) {
                    if values.get(&it.symbol).map(String::as_str) == Some("y") {
                        out.insert(ch.id, m);
                        break;
                    }
                }
            }
        }
        out
    }

    pub fn evaluate(
        &self,
        user_values: &HashMap<String, String>,
        choice_user: &HashMap<usize, usize>,
    ) -> KState {
        let n = self.items.len();
        let mut tri_vals = vec![Tri::No; n];
        let mut str_vals: Vec<String> = vec![String::new(); n];
        let mut has_user = vec![false; n];
        let mut user_tri = vec![Tri::No; n];
        let mut user_str: Vec<String> = vec![String::new(); n];

        // Seed initial state from user_values (.config)
        for (i, item) in self.items.iter().enumerate() {
            if let Some(v) = user_values.get(&item.symbol) {
                has_user[i] = true;
                user_str[i] = v.clone();
                if item.kind.is_tri() || item.kind == KKind::Unknown {
                    let t = Tri::from_str(v).unwrap_or(Tri::No);
                    let t = if item.kind == KKind::Bool { t.clamp_bool() } else { t };
                    user_tri[i] = t;
                    tri_vals[i] = t;
                    str_vals[i] = t.as_str().to_string();
                } else {
                    str_vals[i] = unquote_config_str(v, item.kind);
                    tri_vals[i] = if str_vals[i].is_empty() { Tri::No } else { Tri::Yes };
                }
            } else if item.kind.is_tri() {
                str_vals[i] = "n".to_string();
            }
        }

        // Fixed-point evaluation matching scripts/config/symbol.c
        let mut choice_active = vec![None; self.choices.len()];
        let mut vis_arr = vec![Tri::No; n];
        let mut dir_arr = vec![Tri::Yes; n];
        let mut rev_arr = vec![Tri::No; n];
        let mut imp_arr = vec![Tri::No; n];

        for _pass in 0..16 {
            let mut changed = false;

            let modules_val = self
                .modules_sym
                .map(|id| tri_vals[id])
                .unwrap_or(Tri::Yes);

            // 1. Evaluate choices first
            for ch in &self.choices {
                let ch_vis = eval_expr_tri(&ch.cond, &tri_vals, &str_vals, &self.items);
                let prev = choice_active[ch.id];
                let next = if ch_vis == Tri::No {
                    None
                } else {
                    // Check member visibilities
                    let mut member_vis = Vec::with_capacity(ch.members.len());
                    for &m in &ch.members {
                        let it = &self.items[m];
                        let mv = eval_expr_tri(&it.prompt_cond, &tri_vals, &str_vals, &self.items)
                            .and(ch_vis);
                        member_vis.push((m, mv));
                    }
                    let is_vis = |id: usize| {
                        member_vis.iter().any(|&(m, mv)| m == id && mv != Tri::No)
                    };
                    if let Some(&u) = choice_user.get(&ch.id) {
                        if is_vis(u) {
                            Some(u)
                        } else {
                            pick_choice_default(ch, &tri_vals, &str_vals, &self.items, &is_vis)
                        }
                    } else if ch.optional {
                        None
                    } else {
                        pick_choice_default(ch, &tri_vals, &str_vals, &self.items, &is_vis)
                    }
                };
                if next != prev {
                    choice_active[ch.id] = next;
                    changed = true;
                }
            }

            // 2. Evaluate every symbol
            for i in 0..n {
                let item = &self.items[i];

                // Visibility
                let mut vis = if item.has_prompt {
                    eval_expr_tri(&item.prompt_cond, &tri_vals, &str_vals, &self.items)
                } else {
                    Tri::No
                };
                if let Some(cid) = item.choice_id {
                    let ch_cond = eval_expr_tri(&self.choices[cid].cond, &tri_vals, &str_vals, &self.items);
                    vis = vis.and(ch_cond);
                }
                if vis == Tri::Mod && (item.kind != KKind::Tristate || modules_val == Tri::No) {
                    vis = Tri::Yes;
                }
                vis_arr[i] = vis;

                // Direct dependency
                let mut dir = eval_expr_tri(&item.dir_dep, &tri_vals, &str_vals, &self.items);
                if dir == Tri::Mod && item.kind == KKind::Bool {
                    dir = Tri::Yes;
                }
                dir_arr[i] = dir;

                // Reverse dependency (select)
                let mut rev = Tri::No;
                for edge in &item.rev_selects {
                    let src_val = tri_vals[edge.source];
                    if src_val == Tri::No {
                        continue;
                    }
                    let cond_val = match &edge.cond {
                        Some(c) => eval_expr_tri(c, &tri_vals, &str_vals, &self.items),
                        None => Tri::Yes,
                    };
                    let contrib = src_val.and(cond_val);
                    rev = rev.or(contrib);
                }
                if rev == Tri::Mod && item.kind == KKind::Bool {
                    rev = Tri::Yes;
                }
                rev_arr[i] = rev;

                // Implied dependency
                let mut imp = Tri::No;
                for edge in &item.rev_implies {
                    let src_val = tri_vals[edge.source];
                    if src_val == Tri::No {
                        continue;
                    }
                    let cond_val = match &edge.cond {
                        Some(c) => eval_expr_tri(c, &tri_vals, &str_vals, &self.items),
                        None => Tri::Yes,
                    };
                    imp = imp.or(src_val.and(cond_val));
                }
                if imp == Tri::Mod && item.kind == KKind::Bool {
                    imp = Tri::Yes;
                }
                imp_arr[i] = imp;

                // Compute new value (matching symbol.c sym_calc_value)
                match item.kind {
                    KKind::Bool | KKind::Tristate | KKind::Unknown => {
                        let mut new_tri = Tri::No;
                        if let Some(cid) = item.choice_id {
                            if vis != Tri::No {
                                new_tri = if choice_active[cid] == Some(i) {
                                    Tri::Yes
                                } else {
                                    Tri::No
                                };
                            }
                        } else {
                            let used_user = if vis != Tri::No && has_user[i] {
                                new_tri = user_tri[i].and(vis);
                                true
                            } else {
                                false
                            };
                            if !used_user {
                                // Evaluate default rules
                                for def in &item.defaults {
                                    let c = match &def.cond {
                                        Some(ce) => eval_expr_tri(ce, &tri_vals, &str_vals, &self.items),
                                        None => Tri::Yes,
                                    };
                                    if c == Tri::No {
                                        continue;
                                    }
                                    let dv = eval_default_tri(&def.value_text, &def.value_expr, &tri_vals, &str_vals, &self.items);
                                    new_tri = dv.and(c).and(dir);
                                    break;
                                }
                                // Implied
                                if imp != Tri::No {
                                    new_tri = new_tri.or(imp).and(dir);
                                }
                            }
                            // OpenWrt symbol.c line 384:
                            // if dir_dep == no && rev_dep != no => no; else OR(newval, rev_dep)
                            if dir == Tri::No && rev != Tri::No {
                                new_tri = Tri::No;
                            } else {
                                new_tri = new_tri.or(rev);
                            }
                        }
                        if new_tri == Tri::Mod && item.kind == KKind::Bool {
                            new_tri = Tri::Yes;
                        }
                        if new_tri == Tri::Mod && modules_val == Tri::No {
                            new_tri = Tri::Yes;
                        }
                        if tri_vals[i] != new_tri {
                            tri_vals[i] = new_tri;
                            str_vals[i] = new_tri.as_str().to_string();
                            changed = true;
                        }
                    }
                    KKind::String | KKind::Int | KKind::Hex => {
                        let new_str = if vis != Tri::No && has_user[i] {
                            unquote_config_str(&user_str[i], item.kind)
                        } else if dir == Tri::No && item.has_prompt {
                            String::new()
                        } else {
                            let mut found = String::new();
                            for def in &item.defaults {
                                let c = match &def.cond {
                                    Some(ce) => eval_expr_tri(ce, &tri_vals, &str_vals, &self.items),
                                    None => Tri::Yes,
                                };
                                if c == Tri::No {
                                    continue;
                                }
                                found = eval_default_scalar(&def.value_text, &str_vals, &self.sym_index, item.kind);
                                break;
                            }
                            if found.is_empty() && has_user[i] && dir != Tri::No {
                                unquote_config_str(&user_str[i], item.kind)
                            } else {
                                found
                            }
                        };
                        let new_tri = if new_str.is_empty() { Tri::No } else { Tri::Yes };
                        if str_vals[i] != new_str || tri_vals[i] != new_tri {
                            str_vals[i] = new_str;
                            tri_vals[i] = new_tri;
                            changed = true;
                        }
                    }
                }
            }

            if !changed {
                break;
            }
        }

        // Compute hidden menu paths for UI visibility
        let hidden_menus: HashSet<&[String]> = self
            .menus
            .iter()
            .filter(|m| {
                eval_expr_tri(&m.cond, &tri_vals, &str_vals, &self.items) == Tri::No
                    || eval_expr_tri(&m.visible_expr, &tri_vals, &str_vals, &self.items) == Tri::No
            })
            .map(|m| m.path.as_slice())
            .collect();

        let mut syms = Vec::with_capacity(n);
        let mut values = HashMap::with_capacity(n);
        let mut visible = Vec::with_capacity(n);

        for i in 0..n {
            let item = &self.items[i];
            let vis = vis_arr[i];
            let dir = dir_arr[i];
            let rev = rev_arr[i];
            let _ = imp_arr[i];

            let mut active_selectors: Vec<(usize, Tri)> = Vec::new();
            for edge in &item.rev_selects {
                let src_val = tri_vals[edge.source];
                if src_val == Tri::No {
                    continue;
                }
                let cond_val = match &edge.cond {
                    Some(c) => eval_expr_tri(c, &tri_vals, &str_vals, &self.items),
                    None => Tri::Yes,
                };
                let contrib = src_val.and(cond_val);
                if contrib != Tri::No {
                    if let Some(existing) = active_selectors.iter_mut().find(|(s, _)| *s == edge.source) {
                        existing.1 = existing.1.or(contrib);
                    } else {
                        active_selectors.push((edge.source, contrib));
                    }
                }
            }

            let mut active_impliers = Vec::new();
            for edge in &item.rev_implies {
                let src_val = tri_vals[edge.source];
                if src_val == Tri::No {
                    continue;
                }
                let cond_val = match &edge.cond {
                    Some(c) => eval_expr_tri(c, &tri_vals, &str_vals, &self.items),
                    None => Tri::Yes,
                };
                let contrib = src_val.and(cond_val);
                if contrib != Tri::No && !active_impliers.iter().any(|(s, _)| *s == edge.source) {
                    active_impliers.push((edge.source, contrib));
                }
            }

            let (min_tri, max_tri, locked, lock_reason) = if let Some(cid) = item.choice_id {
                let ch = &self.choices[cid];
                if !ch.optional && choice_active[cid] == Some(i) {
                    (
                        Tri::Yes,
                        Tri::Yes,
                        true,
                        Some(format!("单选组「{}」当前选中项，请点击同组其他选项切换", ch.title)),
                    )
                } else {
                    (Tri::No, vis, vis == Tri::No, None)
                }
            } else if item.kind.is_tri() {
                let min_t = if dir == Tri::No { Tri::No } else { rev };
                let max_t = vis;
                let locked = vis == Tri::No || (dir != Tri::No && vis <= rev);
                let lock_reason = if dir != Tri::No && rev != Tri::No && vis <= rev {
                    Some(self.format_selector_lock(&active_selectors, rev))
                } else if dir != Tri::No && rev == Tri::Mod && item.kind == KKind::Tristate {
                    Some(format!(
                        "{}（最低为 M，只能切换 M / Y，不可取消）",
                        self.format_selector_lock(&active_selectors, rev)
                    ))
                } else if vis == Tri::Mod && item.kind == KKind::Tristate {
                    Some("依赖项当前为 M，最高只能设为 M".to_string())
                } else {
                    None
                };
                (min_t, max_t, locked, lock_reason)
            } else {
                (Tri::No, vis, vis == Tri::No, None)
            };

            let ancestor_hidden = (1..=item.path.len()).any(|k| hidden_menus.contains(&item.path[..k]));
            let menu_visible = item.has_prompt && vis != Tri::No && !ancestor_hidden;
            visible.push(menu_visible);

            let cfg_val = match item.kind {
                KKind::String => {
                    if str_vals[i].is_empty() && !has_user[i] {
                        String::new()
                    } else {
                        format!("\"{}\"", str_vals[i])
                    }
                }
                KKind::Int | KKind::Hex => str_vals[i].clone(),
                _ => tri_vals[i].as_str().to_string(),
            };
            if !cfg_val.is_empty() {
                values.insert(item.symbol.clone(), cfg_val.clone());
            }

            syms.push(SymState {
                visible: vis,
                dir_dep: dir,
                rev_dep: rev,
                tri: tri_vals[i],
                value: cfg_val,
                active_selectors,
                active_impliers,
                min_tri,
                max_tri,
                locked,
                lock_reason,
            });
        }

        KState {
            syms,
            choice_active,
            values,
            visible,
        }
    }

    fn format_selector_lock(&self, selectors: &[(usize, Tri)], rev: Tri) -> String {
        if selectors.is_empty() {
            return format!("被依赖强制选中为 {}", rev.as_str());
        }
        let names: Vec<String> = selectors
            .iter()
            .take(3)
            .map(|&(id, t)| format!("{} (={})", self.items[id].symbol, t.as_str()))
            .collect();
        if selectors.len() > 3 {
            format!(
                "正被 {} 等 {} 项依赖选中，需先取消选中它们",
                names.join("、"),
                selectors.len()
            )
        } else {
            format!("正被 {} 依赖选中，需先取消选中它们", names.join("、"))
        }
    }

    pub fn can_set_tri(&self, state: &KState, sym_id: usize, target: Tri) -> std::result::Result<(), String> {
        let item = self.items.get(sym_id).ok_or_else(|| "未知配置项".to_string())?;
        let st = &state.syms[sym_id];
        if !item.kind.is_tri() {
            return Err("该配置项不是布尔或三态类型".to_string());
        }
        if st.visible == Tri::No {
            return Err(format!("CONFIG_{} 当前依赖未满足，不可修改", item.symbol));
        }
        if item.kind == KKind::Bool && target == Tri::Mod {
            return Err("bool 类型不支持设为 M".to_string());
        }
        if let Some(cid) = item.choice_id {
            let ch = &self.choices[cid];
            if !ch.optional && target != Tri::Yes {
                return Err(format!(
                    "「{}」为必选单选组，不能直接取消当前项；请点击同组其他项切换",
                    ch.title
                ));
            }
            return Ok(());
        }
        if st.dir_dep != Tri::No && st.visible <= st.rev_dep {
            return Err(format!(
                "无法修改 CONFIG_{}：{}",
                item.symbol,
                self.format_selector_lock(&st.active_selectors, st.rev_dep)
            ));
        }
        if target < st.min_tri {
            return Err(format!(
                "无法将 CONFIG_{} 设为 {}：{}",
                item.symbol,
                target.as_str(),
                self.format_selector_lock(&st.active_selectors, st.rev_dep)
            ));
        }
        if target > st.max_tri {
            return Err(format!(
                "无法将 CONFIG_{} 设为 {}：受依赖条件限制，最高只能设为 {}",
                item.symbol,
                target.as_str(),
                st.max_tri.as_str()
            ));
        }
        Ok(())
    }

    pub fn next_allowed_tri(&self, state: &KState, sym_id: usize) -> std::result::Result<Tri, String> {
        let item = self.items.get(sym_id).ok_or_else(|| "未知配置项".to_string())?;
        let st = &state.syms[sym_id];
        if let Some(cid) = item.choice_id {
            let ch = &self.choices[cid];
            if st.tri != Tri::Yes {
                return Ok(Tri::Yes);
            }
            if ch.optional {
                return Ok(Tri::No);
            }
            return Err(format!(
                "「{}」为单选组，请点击同组其他选项进行切换",
                ch.title
            ));
        }
        let old = st.tri;
        let mut cur = old;
        for _ in 0..3 {
            cur = match cur {
                Tri::No => Tri::Mod,
                Tri::Mod => Tri::Yes,
                Tri::Yes => Tri::No,
            };
            if cur == old {
                break;
            }
            if self.can_set_tri(state, sym_id, cur).is_ok() {
                return Ok(cur);
            }
        }
        // Locked — return accurate reason
        if st.dir_dep != Tri::No && st.rev_dep != Tri::No {
            Err(format!(
                "无法取消 CONFIG_{}：{}",
                item.symbol,
                self.format_selector_lock(&st.active_selectors, st.rev_dep)
            ))
        } else {
            Err(format!("CONFIG_{} 当前不可切换", item.symbol))
        }
    }

    pub fn active_range(&self, state: &KState, sym_id: usize) -> Option<(i64, i64)> {
        let item = self.items.get(sym_id)?;
        let radix = if item.kind == KKind::Hex { 16 } else { 10 };
        let tri_vals: Vec<Tri> = state.syms.iter().map(|s| s.tri).collect();
        let str_vals: Vec<String> = state
            .syms
            .iter()
            .enumerate()
            .map(|(i, s)| unquote_config_str(&s.value, self.items[i].kind))
            .collect();
        for r in &item.ranges {
            let ok = match &r.cond {
                Some(c) => eval_expr_tri(c, &tri_vals, &str_vals, &self.items) != Tri::No,
                None => true,
            };
            if ok {
                let lo = resolve_range_bound(&r.min_text, radix, &str_vals, &self.sym_index)?;
                let hi = resolve_range_bound(&r.max_text, radix, &str_vals, &self.sym_index)?;
                return Some((lo, hi));
            }
        }
        None
    }

    pub fn validate_scalar(
        &self,
        state: &KState,
        sym_id: usize,
        raw: &str,
    ) -> std::result::Result<String, String> {
        let item = self.items.get(sym_id).ok_or_else(|| "未知配置项".to_string())?;
        let trimmed = raw.trim();
        match item.kind {
            KKind::String => {
                let inner = unquote_config_str(trimmed, KKind::String);
                Ok(format!("\"{}\"", inner))
            }
            KKind::Int => {
                let n = trimmed
                    .parse::<i64>()
                    .map_err(|_| format!("{} 需要填写十进制整数", item.symbol))?;
                if let Some((lo, hi)) = self.active_range(state, sym_id) {
                    if n < lo || n > hi {
                        return Err(format!("{} 取值范围应为 {} .. {}", item.symbol, lo, hi));
                    }
                }
                Ok(n.to_string())
            }
            KKind::Hex => {
                let hex_str = trimmed
                    .strip_prefix("0x")
                    .or_else(|| trimmed.strip_prefix("0X"))
                    .unwrap_or(trimmed);
                let n = i64::from_str_radix(hex_str, 16)
                    .map_err(|_| format!("{} 需要填写十六进制数", item.symbol))?;
                if let Some((lo, hi)) = self.active_range(state, sym_id) {
                    if n < lo || n > hi {
                        return Err(format!("{} 取值范围应为 0x{:x} .. 0x{:x}", item.symbol, lo, hi));
                    }
                }
                Ok(format!("0x{:x}", n))
            }
            _ => Err("不是标量配置项".to_string()),
        }
    }

    pub fn apply_user_change(
        &self,
        old_state: &KState,
        user_values: &mut HashMap<String, String>,
        choice_user: &mut HashMap<usize, usize>,
        sym_id: usize,
        new_value: &str,
    ) -> std::result::Result<(KState, ChangeReport), String> {
        let item = self.items.get(sym_id).ok_or_else(|| "未知配置项".to_string())?;

        if item.kind.is_tri() {
            let target = Tri::from_str(new_value)
                .ok_or_else(|| format!("无效的三态值：{}", new_value))?;
            self.can_set_tri(old_state, sym_id, target)?;

            if let Some(cid) = item.choice_id {
                let ch = &self.choices[cid];
                if target == Tri::Yes {
                    choice_user.insert(cid, sym_id);
                    for &m in &ch.members {
                        let sym = &self.items[m].symbol;
                        user_values.insert(sym.clone(), if m == sym_id { "y" } else { "n" }.to_string());
                    }
                } else {
                    choice_user.remove(&cid);
                    user_values.insert(item.symbol.clone(), "n".to_string());
                }
            } else {
                user_values.insert(item.symbol.clone(), target.as_str().to_string());
            }
        } else {
            let normalized = self.validate_scalar(old_state, sym_id, new_value)?;
            user_values.insert(item.symbol.clone(), normalized);
        }

        let new_state = self.evaluate(user_values, choice_user);
        let mut report = ChangeReport::default();

        for (i, it) in self.items.iter().enumerate() {
            let old_v = &old_state.syms[i].value;
            let new_v = &new_state.syms[i].value;
            if old_v != new_v {
                let key = format!("CONFIG_{}", it.symbol);
                let write_val = if new_v.is_empty() && it.kind.is_tri() {
                    "n".to_string()
                } else {
                    new_v.clone()
                };
                report.changed_entries.push((key, write_val));
                if i != sym_id && it.kind.is_tri() {
                    let old_t = old_state.syms[i].tri;
                    let new_t = new_state.syms[i].tri;
                    if old_t == Tri::No && new_t != Tri::No {
                        report.auto_enabled.push(it.symbol.clone());
                    } else if old_t != Tri::No && new_t == Tri::No {
                        report.auto_disabled.push(it.symbol.clone());
                    }
                }
            }
        }

        // Always ensure the explicitly edited symbol is included even if previously absent from .config
        let self_key = format!("CONFIG_{}", item.symbol);
        if !report.changed_entries.iter().any(|(k, _)| k == &self_key) {
            let v = &new_state.syms[sym_id].value;
            if !v.is_empty() {
                report.changed_entries.push((self_key, v.clone()));
            }
        }

        Ok((new_state, report))
    }
}

pub fn write_config_batch(text: &str, changes: &[(String, String)]) -> Result<String> {
    if changes.is_empty() {
        return Ok(text.to_string());
    }
    let mut map: HashMap<&str, &str> = HashMap::new();
    for (k, v) in changes {
        if !k.starts_with("CONFIG_") || k.contains('=') || k.contains('\n') {
            anyhow::bail!("无效的配置 key: {}", k);
        }
        map.insert(k.as_str(), v.as_str());
    }

    let mut seen: HashSet<&str> = HashSet::new();
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    for line in &mut lines {
        if let Some(k) = config_key_of(line) {
            if let Some(&v) = map.get(k.as_str()) {
                *line = format_config_line(&k, v);
                seen.insert(map.get_key_value(k.as_str()).unwrap().0);
            }
        }
    }
    for (k, v) in changes {
        if !seen.contains(k.as_str()) {
            // Write enabled or explicitly disabled scalar/tri entries
            if !v.is_empty() {
                lines.push(format_config_line(k, v));
                seen.insert(k.as_str());
            }
        }
    }

    let mut out = lines.join("\n");
    if (text.ends_with('\n') || text.is_empty()) && !out.ends_with('\n') {
        out.push('\n');
    }
    Ok(out)
}

pub fn format_config_line(key: &str, value: &str) -> String {
    if value == "n" || value.is_empty() {
        format!("# {} is not set", key)
    } else {
        format!("{}={}", key, value)
    }
}

pub fn config_key_of(line: &str) -> Option<String> {
    let s = line.trim();
    if let Some(rest) = s.strip_prefix("# ") {
        if let Some(k) = rest.strip_suffix(" is not set") {
            let k = k.trim();
            if k.starts_with("CONFIG_") {
                return Some(k.to_string());
            }
        }
        return None;
    }
    if s.starts_with("CONFIG_") {
        if let Some(eq) = s.find('=') {
            return Some(s[..eq].to_string());
        }
    }
    None
}

pub fn parse_config_map(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in text.lines() {
        let s = line.trim();
        if let Some(k) = s
            .strip_prefix("# ")
            .and_then(|r| r.strip_suffix(" is not set"))
            .map(str::trim)
            .and_then(|k| k.strip_prefix("CONFIG_"))
        {
            out.insert(k.to_string(), "n".to_string());
            continue;
        }
        if let Some(rest) = s.strip_prefix("CONFIG_") {
            if let Some((k, v)) = rest.split_once('=') {
                out.insert(k.to_string(), v.to_string());
            }
        }
    }
    out
}

/// Optional canonical sync via OpenWrt's compiled `scripts/config/conf --olddefconfig`.
pub fn run_conf_olddefconfig(src_dir: &Path, config_path: &Path) -> Result<String> {
    let conf_bin = src_dir.join("scripts/config/conf");
    if !conf_bin.is_file() {
        anyhow::bail!(
            "未找到 {}，请先在源码目录构建一次配置工具或使用 menuconfig",
            conf_bin.display()
        );
    }
    let mut cmd = std::process::Command::new(&conf_bin);
    if let Some(ws_root) = src_dir.parent().and_then(|p| p.parent()) {
        let build_env = crate::shell_env::resolve_build_env_for_workspace(ws_root, true);
        crate::shell_env::apply_build_env_to_command(&mut cmd, &build_env);
    } else {
        crate::shell_env::apply_sanitized_current_path(&mut cmd, None);
    }
    let out = cmd
        .arg("--olddefconfig")
        .arg("-r")
        .arg(config_path)
        .arg("-w")
        .arg(config_path)
        .arg("Config.in")
        .current_dir(src_dir)
        .output()?;
    let mut text = String::from_utf8_lossy(&out.stdout).to_string();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    if !out.status.success() {
        anyhow::bail!("conf --olddefconfig 失败：{}", text.trim());
    }
    Ok(text)
}

fn pick_choice_default(
    ch: &KChoice,
    tri_vals: &[Tri],
    str_vals: &[String],
    items: &[KItem],
    is_vis: &impl Fn(usize) -> bool,
) -> Option<usize> {
    for &(_, sym_id, ref cond) in &ch.defaults {
        let c = match cond {
            Some(ce) => eval_expr_tri(ce, tri_vals, str_vals, items),
            None => Tri::Yes,
        };
        if c != Tri::No && is_vis(sym_id) {
            return Some(sym_id);
        }
    }
    ch.members.iter().copied().find(|&m| is_vis(m))
}

fn resolve_range_bound(
    token: &str,
    radix: u32,
    str_vals: &[String],
    sym_index: &HashMap<String, usize>,
) -> Option<i64> {
    let t = token.trim();
    let raw = if let Some(&id) = sym_index.get(t) {
        str_vals[id].trim()
    } else {
        t
    };
    let clean = if radix == 16 {
        raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")).unwrap_or(raw)
    } else {
        raw
    };
    i64::from_str_radix(clean, radix).ok()
}

fn unquote_config_str(v: &str, kind: KKind) -> String {
    let t = v.trim();
    if kind == KKind::String && t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

fn eval_default_tri(
    raw_text: &str,
    expr: &Expr,
    tri_vals: &[Tri],
    str_vals: &[String],
    items: &[KItem],
) -> Tri {
    let t = raw_text.trim();
    if t.starts_with("$(shell,") {
        // Safe Linux host heuristics for OpenWrt Config.in shell checks
        if t.contains("check-uname.sh Linux") {
            return Tri::Yes;
        }
        if t.contains("check-uname.sh Darwin") {
            return Tri::No;
        }
        return Tri::Yes;
    }
    eval_expr_tri(expr, tri_vals, str_vals, items)
}

fn eval_default_scalar(
    raw_text: &str,
    str_vals: &[String],
    sym_index: &HashMap<String, usize>,
    kind: KKind,
) -> String {
    let t = raw_text.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        return t[1..t.len() - 1].to_string();
    }
    if let Some(&id) = sym_index.get(t) {
        return str_vals[id].clone();
    }
    unquote_config_str(t, kind)
}

fn eval_expr_tri(expr: &Expr, tri_vals: &[Tri], str_vals: &[String], items: &[KItem]) -> Tri {
    match expr {
        Expr::Const(t) => *t,
        Expr::Str(s) => Tri::from_str(s).unwrap_or_else(|| {
            if s.is_empty() || s == "0" { Tri::No } else { Tri::Yes }
        }),
        Expr::Sym(id) => tri_vals.get(*id).copied().unwrap_or(Tri::No),
        Expr::Not(e) => eval_expr_tri(e, tri_vals, str_vals, items).not(),
        Expr::And(a, b) => {
            let av = eval_expr_tri(a, tri_vals, str_vals, items);
            if av == Tri::No {
                Tri::No
            } else {
                av.and(eval_expr_tri(b, tri_vals, str_vals, items))
            }
        }
        Expr::Or(a, b) => {
            let av = eval_expr_tri(a, tri_vals, str_vals, items);
            if av == Tri::Yes {
                Tri::Yes
            } else {
                av.or(eval_expr_tri(b, tri_vals, str_vals, items))
            }
        }
        Expr::Cmp(op, a, b) => {
            let ord_eq = eval_cmp(op, a, b, tri_vals, str_vals, items);
            if ord_eq { Tri::Yes } else { Tri::No }
        }
    }
}

fn eval_cmp(
    op: &CmpOp,
    a: &Expr,
    b: &Expr,
    tri_vals: &[Tri],
    str_vals: &[String],
    items: &[KItem],
) -> bool {
    // Check if both sides are tristate/bool (or n/m/y literals)
    let a_tri = expr_as_tri_operand(a, tri_vals, items);
    let b_tri = expr_as_tri_operand(b, tri_vals, items);
    if let (Some(x), Some(y)) = (a_tri, b_tri) {
        return match op {
            CmpOp::Eq => x == y,
            CmpOp::Ne => x != y,
            CmpOp::Lt => x < y,
            CmpOp::Le => x <= y,
            CmpOp::Gt => x > y,
            CmpOp::Ge => x >= y,
        };
    }
    let sa = expr_as_string(a, tri_vals, str_vals);
    let sb = expr_as_string(b, tri_vals, str_vals);
    match op {
        CmpOp::Eq => sa == sb,
        CmpOp::Ne => sa != sb,
        CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge => {
            let ord = match (parse_num(&sa), parse_num(&sb)) {
                (Some(x), Some(y)) => x.cmp(&y),
                _ => sa.cmp(&sb),
            };
            match op {
                CmpOp::Lt => ord.is_lt(),
                CmpOp::Le => ord.is_le(),
                CmpOp::Gt => ord.is_gt(),
                CmpOp::Ge => ord.is_ge(),
                _ => unreachable!(),
            }
        }
    }
}

fn parse_num(s: &str) -> Option<i64> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        i64::from_str_radix(hex, 16).ok()
    } else {
        t.parse::<i64>().ok()
    }
}

fn expr_as_tri_operand(e: &Expr, tri_vals: &[Tri], items: &[KItem]) -> Option<Tri> {
    match e {
        Expr::Const(t) => Some(*t),
        Expr::Sym(id) => {
            let kind = items.get(*id).map(|i| i.kind).unwrap_or(KKind::Unknown);
            if kind.is_tri() || kind == KKind::Unknown {
                Some(tri_vals[*id])
            } else {
                None
            }
        }
        _ => None,
    }
}

fn expr_as_string(e: &Expr, tri_vals: &[Tri], str_vals: &[String]) -> String {
    match e {
        Expr::Const(t) => t.as_str().to_string(),
        Expr::Str(s) => s.clone(),
        Expr::Sym(id) => str_vals
            .get(*id)
            .cloned()
            .unwrap_or_else(|| tri_vals.get(*id).copied().unwrap_or(Tri::No).as_str().to_string()),
        _ => String::new(),
    }
}

// ============================================================================
// Parser
// ============================================================================

fn join_continuations(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_cont = false;
    for raw in text.lines() {
        let stripped = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(before) = stripped.strip_suffix('\\') {
            if in_cont {
                cur.push(' ');
                cur.push_str(before.trim_start());
            } else {
                cur.push_str(before);
                in_cont = true;
            }
        } else if in_cont {
            cur.push(' ');
            cur.push_str(stripped.trim_start());
            out.push(std::mem::take(&mut cur));
            in_cont = false;
        } else {
            out.push(stripped.to_string());
        }
    }
    if in_cont {
        out.push(cur);
    }
    out
}

fn leading_ws(s: &str) -> usize {
    let mut col = 0;
    for c in s.chars() {
        match c {
            ' ' => col += 1,
            '\t' => col += 8 - (col % 8),
            _ => break,
        }
    }
    col
}

fn unquote(s: &str) -> String {
    let t = s.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

fn first_quoted(s: &str) -> String {
    if let Some(i) = s.find('"') {
        if let Some(j) = s[i + 1..].find('"') {
            return s[i + 1..i + 1 + j].to_string();
        }
    }
    String::new()
}

fn prompt_condition(text: &str) -> String {
    if let Some(i) = text.find('"') {
        if let Some(j) = text[i + 1..].find('"') {
            let tail = text[i + 1 + j + 1..].trim();
            if let Some(rest) = tail.strip_prefix("if ") {
                return strip_inline_comment(rest).trim().to_string();
            }
        }
    }
    String::new()
}

fn strip_inline_comment(s: &str) -> &str {
    let mut in_quote = false;
    for (idx, ch) in s.char_indices() {
        match ch {
            '"' => in_quote = !in_quote,
            '#' if !in_quote => return s[..idx].trim_end(),
            _ => {}
        }
    }
    s.trim_end()
}

/// Split `<head> if <cond>` outside double quotes.
fn split_if_cond(s: &str) -> (String, String) {
    let s = strip_inline_comment(s).trim();
    let bytes = s.as_bytes();
    let mut in_quote = false;
    let mut paren = 0i32;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            in_quote = !in_quote;
        } else if !in_quote {
            if b == b'(' {
                paren += 1;
            } else if b == b')' {
                paren = (paren - 1).max(0);
            } else if paren == 0
                && i > 0
                && bytes[i - 1].is_ascii_whitespace()
                && s[i..].starts_with("if")
                && s.get(i + 2..i + 3)
                    .is_some_and(|c| c.as_bytes()[0].is_ascii_whitespace())
            {
                let lhs = s[..i].trim().to_string();
                let rhs = s[i + 2..].trim().to_string();
                return (lhs, rhs);
            }
        }
        i += 1;
    }
    (s.to_string(), String::new())
}

fn parse_type_line(line: &str) -> Option<(KKind, String, String, Option<(String, String)>)> {
    let line = strip_inline_comment(line).trim();
    if let Some(rest) = line
        .strip_prefix("def_bool")
        .filter(|r| r.is_empty() || r.starts_with(char::is_whitespace))
    {
        let (val, cond) = split_if_cond(rest.trim());
        return Some((KKind::Bool, String::new(), String::new(), Some((val, cond))));
    }
    if let Some(rest) = line
        .strip_prefix("def_tristate")
        .filter(|r| r.is_empty() || r.starts_with(char::is_whitespace))
    {
        let (val, cond) = split_if_cond(rest.trim());
        return Some((KKind::Tristate, String::new(), String::new(), Some((val, cond))));
    }
    for (kw, kind) in [
        ("bool", KKind::Bool),
        ("tristate", KKind::Tristate),
        ("string", KKind::String),
        ("int", KKind::Int),
        ("hex", KKind::Hex),
    ] {
        if line == kw
            || line
                .strip_prefix(kw)
                .is_some_and(|r| r.starts_with(char::is_whitespace))
        {
            let rest = line[kw.len()..].trim();
            return Some((kind, first_quoted(rest), prompt_condition(rest), None));
        }
    }
    None
}

fn is_block_keyword(t: &str) -> bool {
    t.starts_with("config ")
        || t.starts_with("menuconfig ")
        || t.starts_with("menu ")
        || t == "menu"
        || t == "endmenu"
        || t.starts_with("source ")
        || t.starts_with("rsource ")
        || t.starts_with("osource ")
        || t == "choice"
        || t.starts_with("choice ")
        || t == "endchoice"
        || t == "endif"
        || t.starts_with("if ")
        || t.starts_with("comment ")
        || t.starts_with("mainmenu ")
}

fn wildcard_match(pat: &str, name: &str) -> bool {
    if pat == "*" {
        return true;
    }
    if let Some((a, b)) = pat.split_once('*') {
        name.starts_with(a) && name.ends_with(b) && name.len() >= a.len() + b.len()
    } else {
        pat == name
    }
}

fn glob_expand(root: &Path, pattern: &str) -> Vec<PathBuf> {
    let mut cur = vec![root.to_path_buf()];
    for seg in pattern.split('/') {
        let mut next = Vec::new();
        for base in cur {
            if seg.contains('*') {
                if let Ok(rd) = fs::read_dir(&base) {
                    let mut matches: Vec<_> = rd
                        .flatten()
                        .filter(|e| wildcard_match(seg, &e.file_name().to_string_lossy()))
                        .map(|e| e.path())
                        .collect();
                    matches.sort();
                    next.extend(matches);
                }
            } else if !seg.is_empty() {
                next.push(base.join(seg));
            }
        }
        cur = next;
        if cur.is_empty() {
            break;
        }
    }
    cur.into_iter().filter(|p| p.is_file()).collect()
}

fn parse_kcfg_file(src_root: &Path, file: &Path, st: &mut KParse) {
    if !st.seen.insert(file.to_path_buf()) {
        return;
    }
    let text = match fs::read_to_string(file) {
        Ok(t) => t,
        Err(_) => return,
    };
    let lines = join_continuations(&text);
    let mut i = 0;
    while i < lines.len() {
        let raw = &lines[i];
        let t = raw.trim();
        if t.is_empty() || t.starts_with('#') || t.starts_with("mainmenu ") {
            i += 1;
            continue;
        }
        if t == "endmenu" {
            if matches!(st.owner_stack.last(), Some(BlockOwner::Comment)) {
                st.owner_stack.pop();
            }
            if matches!(st.owner_stack.last(), Some(BlockOwner::Menu(_))) {
                st.owner_stack.pop();
                st.menu_stack.pop();
                st.path_stack.pop();
            }
            i += 1;
            continue;
        }
        if t == "endchoice" {
            if matches!(st.owner_stack.last(), Some(BlockOwner::Comment)) {
                st.owner_stack.pop();
            }
            if matches!(st.owner_stack.last(), Some(BlockOwner::Choice(_, _))) {
                st.owner_stack.pop();
                st.choice_stack.pop();
                st.menu_stack.pop();
                st.path_stack.pop();
            }
            i += 1;
            continue;
        }
        if let Some(rest) = t.strip_prefix("menu ") {
            if matches!(st.owner_stack.last(), Some(BlockOwner::Comment)) {
                st.owner_stack.pop();
            }
            let title = unquote(strip_inline_comment(rest));
            if !title.is_empty() {
                st.path_stack.push(title.clone());
                let order = st.next_order();
                let mi = st.raw_menus.len();
                st.raw_menus.push(RawMenu {
                    path: st.path_stack.clone(),
                    title,
                    order,
                    is_choice: false,
                    choice_id: None,
                    conds: st.if_stack.clone(),
                    visible_conds: Vec::new(),
                });
                st.menu_stack.push(mi);
                st.owner_stack.push(BlockOwner::Menu(mi));
            }
            i += 1;
            continue;
        }
        if t == "menu" {
            i += 1;
            continue;
        }
        if t == "choice" || t.starts_with("choice ") {
            if matches!(st.owner_stack.last(), Some(BlockOwner::Comment)) {
                st.owner_stack.pop();
            }
            let cid = st.raw_choices.len();
            let mut title = String::new();
            let mut optional = false;
            let mut kind = KKind::Bool;
            let mut conds = st.if_stack.clone();
            let mut defaults = Vec::new();
            let mut j = i + 1;
            while j < lines.len() {
                let lt = strip_inline_comment(lines[j].trim()).trim();
                if lt.is_empty() || lt.starts_with('#') {
                    j += 1;
                    continue;
                }
                if is_block_keyword(lt) {
                    break;
                }
                if lt == "optional" {
                    optional = true;
                } else if let Some(rest) = lt.strip_prefix("prompt ") {
                    let p = first_quoted(rest);
                    if !p.is_empty() {
                        title = p;
                    }
                    let pc = prompt_condition(rest);
                    if !pc.is_empty() {
                        conds.push(pc);
                    }
                } else if let Some(rest) = lt.strip_prefix("depends on ") {
                    let d = rest.trim();
                    if !d.is_empty() {
                        conds.push(d.to_string());
                    }
                } else if let Some(rest) = lt.strip_prefix("default ") {
                    let (sym, c) = split_if_cond(rest);
                    if !sym.is_empty() {
                        defaults.push((sym, c));
                    }
                } else if lt == "bool" || lt.starts_with("bool ") {
                    kind = KKind::Bool;
                    let p = first_quoted(lt);
                    if !p.is_empty() && title.is_empty() {
                        title = p;
                    }
                    let pc = prompt_condition(lt);
                    if !pc.is_empty() {
                        conds.push(pc);
                    }
                } else if lt == "tristate" || lt.starts_with("tristate ") {
                    kind = KKind::Tristate;
                    let p = first_quoted(lt);
                    if !p.is_empty() && title.is_empty() {
                        title = p;
                    }
                    let pc = prompt_condition(lt);
                    if !pc.is_empty() {
                        conds.push(pc);
                    }
                } else if lt == "help" || lt == "---help---" {
                    let indent = leading_ws(&lines[j]);
                    j += 1;
                    while j < lines.len() {
                        if !lines[j].trim().is_empty() && leading_ws(&lines[j]) <= indent {
                            break;
                        }
                        j += 1;
                    }
                    continue;
                }
                j += 1;
            }
            if title.is_empty() {
                title = "Choice".to_string();
            }
            st.path_stack.push(title.clone());
            let order = st.next_order();
            let mi = st.raw_menus.len();
            st.raw_menus.push(RawMenu {
                path: st.path_stack.clone(),
                title: title.clone(),
                order,
                is_choice: true,
                choice_id: Some(cid),
                conds: conds.clone(),
                visible_conds: Vec::new(),
            });
            st.raw_choices.push(RawChoice {
                id: cid,
                title,
                optional,
                kind,
                conds,
                defaults,
                members: Vec::new(),
            });
            st.menu_stack.push(mi);
            st.choice_stack.push(cid);
            st.owner_stack.push(BlockOwner::Choice(cid, mi));
            i = j;
            continue;
        }
        if t.starts_with("source ") || t.starts_with("rsource ") || t.starts_with("osource ") {
            let is_rel = t.starts_with("rsource ");
            let rest = t.split_whitespace().skip(1).collect::<Vec<_>>().join(" ");
            let pat = first_quoted(&rest);
            let pat = if pat.is_empty() { rest.trim().to_string() } else { pat };
            if !pat.is_empty() {
                let base = if is_rel {
                    file.parent().unwrap_or(src_root)
                } else {
                    src_root
                };
                for f in glob_expand(base, &pat) {
                    parse_kcfg_file(src_root, &f, st);
                }
            }
            i += 1;
            continue;
        }
        if t == "endif" {
            st.if_stack.pop();
            i += 1;
            continue;
        }
        if let Some(rest) = t.strip_prefix("if ") {
            if matches!(st.owner_stack.last(), Some(BlockOwner::Comment)) {
                st.owner_stack.pop();
            }
            let c = strip_inline_comment(rest).trim().to_string();
            st.if_stack.push(c);
            i += 1;
            continue;
        }
        if t.starts_with("comment ") {
            if matches!(st.owner_stack.last(), Some(BlockOwner::Comment)) {
                st.owner_stack.pop();
            }
            st.owner_stack.push(BlockOwner::Comment);
            i += 1;
            continue;
        }
        if let Some(rest) = t.strip_prefix("depends on ") {
            let d = strip_inline_comment(rest).trim();
            if !d.is_empty() {
                match st.owner_stack.last() {
                    Some(BlockOwner::Menu(mi)) => st.raw_menus[*mi].conds.push(d.to_string()),
                    Some(BlockOwner::Choice(cid, mi)) => {
                        st.raw_choices[*cid].conds.push(d.to_string());
                        st.raw_menus[*mi].conds.push(d.to_string());
                    }
                    Some(BlockOwner::Comment) | Some(BlockOwner::Root) | None => {}
                }
            }
            i += 1;
            continue;
        }
        if let Some(rest) = t.strip_prefix("visible if ") {
            let v = strip_inline_comment(rest).trim();
            if !v.is_empty() {
                if let Some(BlockOwner::Menu(mi)) = st.owner_stack.last() {
                    st.raw_menus[*mi].visible_conds.push(v.to_string());
                }
            }
            i += 1;
            continue;
        }
        if let Some(sym) = t
            .strip_prefix("config ")
            .or_else(|| t.strip_prefix("menuconfig "))
        {
            if matches!(st.owner_stack.last(), Some(BlockOwner::Comment)) {
                st.owner_stack.pop();
            }
            let block_indent = leading_ws(raw);
            let sym_name = strip_inline_comment(sym).trim().to_string();
            let cur_choice = st.choice_stack.last().copied();
            let mut item = RawItem {
                symbol: sym_name.clone(),
                prompt: String::new(),
                has_prompt: false,
                kind: KKind::Unknown,
                default_lines: Vec::new(),
                depends_lines: Vec::new(),
                select_lines: Vec::new(),
                imply_lines: Vec::new(),
                range_lines: Vec::new(),
                help: String::new(),
                path: st.path_stack.clone(),
                order: st.next_order(),
                enclosing_if: st.if_stack.clone(),
                enclosing_menu_deps: st.enclosing_menu_deps(),
                enclosing_menu_vis: st.enclosing_menu_vis(),
                prompt_cond: String::new(),
                choice_id: cur_choice,
                is_modules_option: false,
            };
            i += 1;
            while i < lines.len() {
                let l = &lines[i];
                let lt_raw = l.trim();
                if lt_raw.is_empty() || lt_raw.starts_with('#') {
                    i += 1;
                    continue;
                }
                if is_block_keyword(lt_raw) {
                    break;
                }
                if lt_raw == "help" || lt_raw == "---help---" {
                    i += 1;
                    while i < lines.len() {
                        let hl = &lines[i];
                        if hl.trim().is_empty() {
                            item.help.push('\n');
                            i += 1;
                            continue;
                        }
                        if leading_ws(hl) <= block_indent {
                            break;
                        }
                        item.help.push_str(hl.trim());
                        item.help.push('\n');
                        i += 1;
                    }
                    continue;
                }
                let lt = strip_inline_comment(lt_raw).trim();
                if lt == "modules" || lt == "option modules" {
                    item.is_modules_option = true;
                    i += 1;
                    continue;
                }
                if let Some((kind, prompt, pcond, def_pair)) = parse_type_line(lt) {
                    if item.kind == KKind::Unknown {
                        item.kind = kind;
                    }
                    if !prompt.is_empty() && item.prompt.is_empty() {
                        item.prompt = prompt;
                        item.has_prompt = true;
                    }
                    if !pcond.is_empty() && item.prompt_cond.is_empty() {
                        item.prompt_cond = pcond;
                    }
                    if let Some((dv, dc)) = def_pair {
                        if !dv.is_empty() {
                            item.default_lines.push((dv, dc));
                        }
                    }
                    i += 1;
                    continue;
                }
                if let Some(rest) = lt.strip_prefix("prompt ") {
                    let p = first_quoted(rest);
                    if !p.is_empty() && item.prompt.is_empty() {
                        item.prompt = p;
                        item.has_prompt = true;
                    }
                    let pc = prompt_condition(rest);
                    if !pc.is_empty() && item.prompt_cond.is_empty() {
                        item.prompt_cond = pc;
                    }
                    i += 1;
                    continue;
                }
                if let Some(rest) = lt.strip_prefix("depends on ") {
                    let d = rest.trim();
                    if !d.is_empty() {
                        item.depends_lines.push(d.to_string());
                    }
                    i += 1;
                    continue;
                }
                if let Some(rest) = lt.strip_prefix("select ") {
                    let (target, cond) = split_if_cond(rest);
                    if !target.is_empty() {
                        item.select_lines.push((target, cond));
                    }
                    i += 1;
                    continue;
                }
                if let Some(rest) = lt.strip_prefix("imply ") {
                    let (target, cond) = split_if_cond(rest);
                    if !target.is_empty() {
                        item.imply_lines.push((target, cond));
                    }
                    i += 1;
                    continue;
                }
                if let Some(rest) = lt.strip_prefix("default ") {
                    let (val, cond) = split_if_cond(rest);
                    if !val.is_empty() {
                        item.default_lines.push((val, cond));
                    }
                    i += 1;
                    continue;
                }
                if let Some(rest) = lt.strip_prefix("range ") {
                    let (lhs, cond) = split_if_cond(rest);
                    let mut parts = lhs.split_whitespace();
                    if let (Some(lo), Some(hi)) = (parts.next(), parts.next()) {
                        item.range_lines.push((lo.to_string(), hi.to_string(), cond));
                    }
                    i += 1;
                    continue;
                }
                i += 1;
            }
            if let Some(cid) = cur_choice {
                if item.kind == KKind::Unknown {
                    item.kind = st.raw_choices[cid].kind;
                }
                if !st.raw_choices[cid].members.contains(&sym_name) {
                    st.raw_choices[cid].members.push(sym_name);
                }
            }
            st.raw_items.push(item);
            continue;
        }
        i += 1;
    }
}

fn join_conds(parts: &[String]) -> String {
    let non_empty: Vec<String> = parts
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| format!("({})", s))
        .collect();
    non_empty.join(" && ")
}

fn finalize_parse(st: KParse) -> KconfigEngine {
    // 1. Merge duplicate symbol definitions (attach per-location conditions BEFORE merging!)
    let mut sym_index: HashMap<String, usize> = HashMap::new();
    let mut merged: Vec<RawItem> = Vec::new();
    let mut merged_dir_branches: Vec<Vec<String>> = Vec::new();
    let mut modules_sym: Option<usize> = None;

    for mut raw in st.raw_items {
        if raw.symbol.is_empty() {
            continue;
        }
        let mut loc_parts = raw.enclosing_if.clone();
        loc_parts.extend(raw.enclosing_menu_deps.clone());
        loc_parts.extend(raw.depends_lines.clone());
        let loc_dep = join_conds(&loc_parts);

        // Bind each select/imply/default to this definition's local dependency scope
        let bind_cond = |cond: String| -> String {
            match (loc_dep.is_empty(), cond.trim().is_empty()) {
                (true, true) => String::new(),
                (true, false) => cond,
                (false, true) => loc_dep.clone(),
                (false, false) => format!("({}) && ({})", loc_dep, cond.trim()),
            }
        };
        raw.select_lines = raw
            .select_lines
            .into_iter()
            .map(|(t, c)| (t, bind_cond(c)))
            .collect();
        raw.imply_lines = raw
            .imply_lines
            .into_iter()
            .map(|(t, c)| (t, bind_cond(c)))
            .collect();
        raw.default_lines = raw
            .default_lines
            .into_iter()
            .map(|(v, c)| (v, bind_cond(c)))
            .collect();

        if let Some(&idx) = sym_index.get(&raw.symbol) {
            let dst = &mut merged[idx];
            if dst.kind == KKind::Unknown && raw.kind != KKind::Unknown {
                dst.kind = raw.kind;
            }
            if !dst.has_prompt && raw.has_prompt {
                dst.prompt = raw.prompt;
                dst.has_prompt = true;
                dst.path = raw.path;
                dst.order = raw.order;
                dst.prompt_cond = raw.prompt_cond;
                dst.enclosing_if = raw.enclosing_if.clone();
                dst.enclosing_menu_deps = raw.enclosing_menu_deps.clone();
                dst.enclosing_menu_vis = raw.enclosing_menu_vis.clone();
                dst.choice_id = raw.choice_id;
            }
            if dst.help.is_empty() && !raw.help.is_empty() {
                dst.help = raw.help;
            }
            dst.select_lines.extend(raw.select_lines);
            dst.imply_lines.extend(raw.imply_lines);
            dst.default_lines.extend(raw.default_lines);
            dst.range_lines.extend(raw.range_lines);
            merged_dir_branches[idx].push(loc_dep);
            if raw.is_modules_option {
                dst.is_modules_option = true;
                modules_sym = Some(idx);
            }
        } else {
            let idx = merged.len();
            if raw.is_modules_option || raw.symbol == "MODULES" {
                modules_sym = Some(idx);
            }
            sym_index.insert(raw.symbol.clone(), idx);
            merged.push(raw);
            merged_dir_branches.push(vec![loc_dep]);
        }
    }

    // Ensure any symbol referenced in select/imply/choice defaults exists in symbol table
    let mut extra_syms = Vec::new();
    for raw in &merged {
        for (t, _) in &raw.select_lines {
            if !sym_index.contains_key(t) {
                extra_syms.push(t.clone());
            }
        }
        for (t, _) in &raw.imply_lines {
            if !sym_index.contains_key(t) {
                extra_syms.push(t.clone());
            }
        }
    }
    for ch in &st.raw_choices {
        for (s, _) in &ch.defaults {
            if !sym_index.contains_key(s) {
                extra_syms.push(s.clone());
            }
        }
    }
    for name in extra_syms {
        if sym_index.contains_key(&name) {
            continue;
        }
        let idx = merged.len();
        sym_index.insert(name.clone(), idx);
        merged.push(RawItem {
            symbol: name,
            prompt: String::new(),
            has_prompt: false,
            kind: KKind::Bool,
            default_lines: Vec::new(),
            depends_lines: Vec::new(),
            select_lines: Vec::new(),
            imply_lines: Vec::new(),
            range_lines: Vec::new(),
            help: String::new(),
            path: Vec::new(),
            order: usize::MAX,
            enclosing_if: Vec::new(),
            enclosing_menu_deps: Vec::new(),
            enclosing_menu_vis: Vec::new(),
            prompt_cond: String::new(),
            choice_id: None,
            is_modules_option: false,
        });
        merged_dir_branches.push(vec![String::new()]);
    }

    // 2. Compile menus
    let menus: Vec<KMenuInfo> = st
        .raw_menus
        .into_iter()
        .map(|m| {
            let cond_text = join_conds(&m.conds);
            let visible_text = join_conds(&m.visible_conds);
            let cond = compile_expr(&cond_text, &sym_index);
            let visible_expr = compile_expr(&visible_text, &sym_index);
            KMenuInfo {
                path: m.path,
                title: m.title,
                order: m.order,
                is_choice: m.is_choice,
                choice_id: m.choice_id,
                cond,
                visible_expr,
            }
        })
        .collect();

    // 3. Compile choices
    let choices: Vec<KChoice> = st
        .raw_choices
        .into_iter()
        .map(|c| {
            let cond_text = join_conds(&c.conds);
            let cond = compile_expr(&cond_text, &sym_index);
            let defaults = c
                .defaults
                .into_iter()
                .filter_map(|(sym, cond_s)| {
                    let id = *sym_index.get(&sym)?;
                    let ce = if cond_s.trim().is_empty() {
                        None
                    } else {
                        Some(compile_expr(&cond_s, &sym_index))
                    };
                    Some((sym, id, ce))
                })
                .collect();
            let members = c
                .members
                .into_iter()
                .filter_map(|sym| sym_index.get(&sym).copied())
                .collect();
            KChoice {
                id: c.id,
                title: c.title,
                optional: c.optional,
                cond,
                defaults,
                members,
            }
        })
        .collect();

    // 4. Compile items & reverse dependency indexes
    let n = merged.len();
    let mut items: Vec<KItem> = Vec::with_capacity(n);
    for (id, raw) in merged.into_iter().enumerate() {
        // Multi-definition symbol dir_dep is OR of all defining locations (empty = unconditional y)
        let branches = &merged_dir_branches[id];
        let dir_dep_text = if branches.iter().any(|b| b.is_empty()) {
            String::new()
        } else {
            branches
                .iter()
                .map(|b| format!("({})", b))
                .collect::<Vec<_>>()
                .join(" || ")
        };
        let dir_dep = compile_expr(&dir_dep_text, &sym_index);

        let mut vis_parts = raw.enclosing_if.clone();
        vis_parts.extend(raw.enclosing_menu_deps.clone());
        vis_parts.extend(raw.depends_lines.clone());
        vis_parts.extend(raw.enclosing_menu_vis.clone());
        if !raw.prompt_cond.is_empty() {
            vis_parts.push(raw.prompt_cond.clone());
        }
        let prompt_cond_text = join_conds(&vis_parts);
        let prompt_cond = compile_expr(&prompt_cond_text, &sym_index);

        let mut dep_syms = Vec::new();
        dir_dep.collect_syms(&mut dep_syms);

        let selects = raw
            .select_lines
            .into_iter()
            .filter_map(|(t, c)| {
                let tid = *sym_index.get(&t)?;
                let cond = if c.trim().is_empty() {
                    None
                } else {
                    Some(compile_expr(&c, &sym_index))
                };
                Some(SelectEdge {
                    target_sym: t,
                    target: tid,
                    cond_text: c,
                    cond,
                })
            })
            .collect();

        let implies = raw
            .imply_lines
            .into_iter()
            .filter_map(|(t, c)| {
                let tid = *sym_index.get(&t)?;
                let cond = if c.trim().is_empty() {
                    None
                } else {
                    Some(compile_expr(&c, &sym_index))
                };
                Some(SelectEdge {
                    target_sym: t,
                    target: tid,
                    cond_text: c,
                    cond,
                })
            })
            .collect();

        let default_text = raw
            .default_lines
            .iter()
            .map(|(v, c)| {
                if c.is_empty() {
                    v.clone()
                } else {
                    format!("{} if {}", v, c)
                }
            })
            .collect::<Vec<_>>()
            .join(" | ");

        let defaults = raw
            .default_lines
            .into_iter()
            .map(|(v, c)| {
                let value_expr = compile_expr(&v, &sym_index);
                let cond = if c.trim().is_empty() {
                    None
                } else {
                    Some(compile_expr(&c, &sym_index))
                };
                DefaultRule {
                    value_text: v,
                    value_expr,
                    cond,
                }
            })
            .collect();

        let ranges = raw
            .range_lines
            .into_iter()
            .map(|(lo, hi, c)| {
                let cond = if c.trim().is_empty() {
                    None
                } else {
                    Some(compile_expr(&c, &sym_index))
                };
                RangeRule {
                    min_text: lo,
                    max_text: hi,
                    cond,
                }
            })
            .collect();

        let depends_text = raw.depends_lines.join(" && ");

        items.push(KItem {
            symbol: raw.symbol,
            prompt: raw.prompt,
            has_prompt: raw.has_prompt,
            kind: raw.kind,
            default_text,
            depends_text,
            help: raw.help,
            path: raw.path,
            order: raw.order,
            dir_dep,
            prompt_cond,
            selects,
            implies,
            rev_selects: Vec::new(),
            rev_implies: Vec::new(),
            defaults,
            ranges,
            choice_id: raw.choice_id,
            dep_syms,
        });
    }

    // Build reverse select and reverse imply indexes
    let mut rev_selects: Vec<Vec<RevEdge>> = vec![Vec::new(); n];
    let mut rev_implies: Vec<Vec<RevEdge>> = vec![Vec::new(); n];

    for i in 0..n {
        for edge in &items[i].selects {
            rev_selects[edge.target].push(RevEdge {
                source: i,
                cond: edge.cond.clone(),
            });
        }
        for edge in &items[i].implies {
            rev_implies[edge.target].push(RevEdge {
                source: i,
                cond: edge.cond.clone(),
            });
        }
    }

    for i in 0..n {
        items[i].rev_selects = std::mem::take(&mut rev_selects[i]);
        items[i].rev_implies = std::mem::take(&mut rev_implies[i]);
    }

    KconfigEngine {
        items,
        menus,
        choices,
        sym_index,
        modules_sym,
    }
}

// ============================================================================
// Expression Tokenizer & Compiler
// ============================================================================

fn cond_tokenize(s: &str) -> Vec<String> {
    let cs: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '&' && i + 1 < cs.len() && cs[i + 1] == '&' {
            out.push("&&".to_string());
            i += 2;
            continue;
        }
        if c == '|' && i + 1 < cs.len() && cs[i + 1] == '|' {
            out.push("||".to_string());
            i += 2;
            continue;
        }
        if c == '!' && i + 1 < cs.len() && cs[i + 1] == '=' {
            out.push("!=".to_string());
            i += 2;
            continue;
        }
        if c == '!' {
            out.push("!".to_string());
            i += 1;
            continue;
        }
        if (c == '<' || c == '>') && i + 1 < cs.len() && cs[i + 1] == '=' {
            out.push(format!("{}=", c));
            i += 2;
            continue;
        }
        if c == '<' || c == '>' || c == '=' || c == '(' || c == ')' {
            out.push(c.to_string());
            i += 1;
            continue;
        }
        if c == '"' {
            let mut j = i + 1;
            while j < cs.len() && cs[j] != '"' {
                j += 1;
            }
            let end = if j < cs.len() { j + 1 } else { j };
            out.push(cs[i..end].iter().collect());
            i = end;
            continue;
        }
        let mut j = i;
        while j < cs.len()
            && (cs[j].is_alphanumeric()
                || cs[j] == '_'
                || cs[j] == '-'
                || cs[j] == '.'
                || cs[j] == '+')
        {
            j += 1;
        }
        if j == i {
            i += 1;
        } else {
            out.push(cs[i..j].iter().collect());
            i = j;
        }
    }
    out
}

struct ExprCompiler<'a> {
    toks: Vec<String>,
    pos: usize,
    sym_index: &'a HashMap<String, usize>,
}

impl<'a> ExprCompiler<'a> {
    fn peek(&self) -> Option<&str> {
        self.toks.get(self.pos).map(String::as_str)
    }

    fn parse_or(&mut self) -> Option<Expr> {
        let mut lhs = self.parse_and()?;
        while self.peek() == Some("||") {
            self.pos += 1;
            let rhs = self.parse_and()?;
            lhs = Expr::Or(Box::new(lhs), Box::new(rhs));
        }
        Some(lhs)
    }

    fn parse_and(&mut self) -> Option<Expr> {
        let mut lhs = self.parse_unary()?;
        while self.peek() == Some("&&") {
            self.pos += 1;
            let rhs = self.parse_unary()?;
            lhs = Expr::And(Box::new(lhs), Box::new(rhs));
        }
        Some(lhs)
    }

    fn parse_unary(&mut self) -> Option<Expr> {
        if self.peek() == Some("!") {
            self.pos += 1;
            return Some(Expr::Not(Box::new(self.parse_unary()?)));
        }
        if self.peek() == Some("(") {
            self.pos += 1;
            let inner = self.parse_or()?;
            if self.peek() == Some(")") {
                self.pos += 1;
            }
            return Some(inner);
        }
        let tok = self.toks.get(self.pos)?.clone();
        self.pos += 1;
        let lhs = self.atom(&tok);
        if let Some(op_s) = self.peek() {
            let op = match op_s {
                "=" => Some(CmpOp::Eq),
                "!=" => Some(CmpOp::Ne),
                "<" => Some(CmpOp::Lt),
                "<=" => Some(CmpOp::Le),
                ">" => Some(CmpOp::Gt),
                ">=" => Some(CmpOp::Ge),
                _ => None,
            };
            if let Some(op) = op {
                self.pos += 1;
                let rhs_tok = self.toks.get(self.pos)?.clone();
                self.pos += 1;
                let rhs = self.atom(&rhs_tok);
                return Some(Expr::Cmp(op, Box::new(lhs), Box::new(rhs)));
            }
        }
        Some(lhs)
    }

    fn atom(&self, tok: &str) -> Expr {
        if tok.len() >= 2 && tok.starts_with('"') && tok.ends_with('"') {
            return Expr::Str(tok[1..tok.len() - 1].to_string());
        }
        match tok {
            "y" => Expr::Const(Tri::Yes),
            "m" => Expr::Const(Tri::Mod),
            "n" => Expr::Const(Tri::No),
            _ => {
                if let Some(&id) = self.sym_index.get(tok) {
                    Expr::Sym(id)
                } else if tok.chars().all(|c| c.is_ascii_digit())
                    || tok.starts_with("0x")
                    || tok.starts_with("0X")
                {
                    Expr::Str(tok.to_string())
                } else {
                    // Unknown symbol evaluates to n in Kconfig
                    Expr::Const(Tri::No)
                }
            }
        }
    }
}

fn compile_expr(expr: &str, sym_index: &HashMap<String, usize>) -> Expr {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return Expr::Const(Tri::Yes);
    }
    let toks = cond_tokenize(trimmed);
    if toks.is_empty() {
        return Expr::Const(Tri::Yes);
    }
    let mut c = ExprCompiler {
        toks,
        pos: 0,
        sym_index,
    };
    c.parse_or().unwrap_or(Expr::Const(Tri::Yes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owrt::temp_dir_for_test;

    fn engine_from(tag: &str, kconfig: &str) -> KconfigEngine {
        let dir = temp_dir_for_test(tag);
        fs::write(dir.join("Config.in"), kconfig).unwrap();
        let eng = KconfigEngine::parse(&dir).unwrap();
        let _ = fs::remove_dir_all(&dir);
        eng
    }

    #[test]
    fn select_auto_enables_and_locks_target_until_selector_disabled() {
        let eng = engine_from(
            "kc-select-lock",
            r#"
config MODULES
    modules
    bool
    default y

config APP
    tristate "My App"
    select LIB_A

config LIB_A
    tristate "Lib A"
    select LIB_B

config LIB_B
    bool "Lib B"
"#,
        );
        let app_id = eng.sym_id("APP").unwrap();
        let lib_a_id = eng.sym_id("LIB_A").unwrap();
        let lib_b_id = eng.sym_id("LIB_B").unwrap();

        let mut user = parse_config_map("# CONFIG_APP is not set\n# CONFIG_LIB_A is not set\n# CONFIG_LIB_B is not set\n");
        let mut ch_user = HashMap::new();
        let st0 = eng.evaluate(&user, &ch_user);
        assert_eq!(st0.syms[app_id].tri, Tri::No);
        assert_eq!(st0.syms[lib_a_id].tri, Tri::No);
        assert_eq!(st0.syms[lib_b_id].tri, Tri::No);

        // Enable APP=y -> LIB_A and LIB_B automatically become y and locked!
        let (st1, rep1) = eng.apply_user_change(&st0, &mut user, &mut ch_user, app_id, "y").unwrap();
        assert_eq!(st1.syms[app_id].tri, Tri::Yes);
        assert_eq!(st1.syms[lib_a_id].tri, Tri::Yes);
        assert_eq!(st1.syms[lib_b_id].tri, Tri::Yes);
        assert!(st1.syms[lib_a_id].locked);
        assert!(st1.syms[lib_b_id].locked);
        assert!(rep1.auto_enabled.contains(&"LIB_A".to_string()));
        assert!(rep1.auto_enabled.contains(&"LIB_B".to_string()));

        // Attempting to uncheck LIB_A or LIB_B while APP=y MUST fail!
        let err = eng.can_set_tri(&st1, lib_a_id, Tri::No).unwrap_err();
        assert!(err.contains("APP"), "err={err}");
        assert!(eng.next_allowed_tri(&st1, lib_a_id).is_err());
        assert!(eng.apply_user_change(&st1, &mut user, &mut ch_user, lib_b_id, "n").is_err());

        // Set APP=m -> LIB_A rev_dep becomes M (can toggle M<->Y, CANNOT set N), LIB_B is bool so stays locked Y!
        let (st2, _) = eng.apply_user_change(&st1, &mut user, &mut ch_user, app_id, "m").unwrap();
        assert_eq!(st2.syms[lib_a_id].tri, Tri::Mod);
        assert!(!st2.syms[lib_a_id].locked);
        assert_eq!(st2.syms[lib_a_id].min_tri, Tri::Mod);
        assert!(eng.can_set_tri(&st2, lib_a_id, Tri::No).is_err());
        assert!(eng.can_set_tri(&st2, lib_a_id, Tri::Yes).is_ok());
        assert_eq!(eng.next_allowed_tri(&st2, lib_a_id).unwrap(), Tri::Yes);
        assert_eq!(st2.syms[lib_b_id].tri, Tri::Yes);
        assert!(st2.syms[lib_b_id].locked);

        // Disable APP=n -> LIB_A and LIB_B automatically revert to n and unlock!
        let (st3, rep3) = eng.apply_user_change(&st2, &mut user, &mut ch_user, app_id, "n").unwrap();
        assert_eq!(st3.syms[lib_a_id].tri, Tri::No);
        assert_eq!(st3.syms[lib_b_id].tri, Tri::No);
        assert!(!st3.syms[lib_a_id].locked);
        assert!(!st3.syms[lib_b_id].locked);
        assert!(rep3.auto_disabled.contains(&"LIB_A".to_string()));
        assert!(rep3.auto_disabled.contains(&"LIB_B".to_string()));
    }

    #[test]
    fn tristate_depends_caps_child_to_mod() {
        let eng = engine_from(
            "kc-dep-mod",
            r#"
config MODULES
    modules
    bool
    default y

config PARENT
    tristate "Parent"

config CHILD
    tristate "Child"
    depends on PARENT
"#,
        );
        let parent_id = eng.sym_id("PARENT").unwrap();
        let child_id = eng.sym_id("CHILD").unwrap();
        let mut user = parse_config_map("CONFIG_PARENT=m\n# CONFIG_CHILD is not set\n");
        let mut ch_user = HashMap::new();
        let st = eng.evaluate(&user, &ch_user);
        assert_eq!(st.syms[child_id].max_tri, Tri::Mod);
        assert!(eng.can_set_tri(&st, child_id, Tri::Mod).is_ok());
        assert!(eng.can_set_tri(&st, child_id, Tri::Yes).is_err());
        assert_eq!(eng.next_allowed_tri(&st, child_id).unwrap(), Tri::Mod);

        // Set child=m then disable parent -> child drops to n!
        let (st1, _) = eng.apply_user_change(&st, &mut user, &mut ch_user, child_id, "m").unwrap();
        assert_eq!(st1.syms[child_id].tri, Tri::Mod);
        let (st2, rep) = eng.apply_user_change(&st1, &mut user, &mut ch_user, parent_id, "n").unwrap();
        assert_eq!(st2.syms[child_id].tri, Tri::No);
        assert!(!st2.visible[child_id]);
        assert!(rep.auto_disabled.contains(&"CHILD".to_string()));
    }

    #[test]
    fn choice_enforces_radio_mutual_exclusion_and_selects() {
        let eng = engine_from(
            "kc-choice",
            r#"
choice
    prompt "Compression"
    default COMP_GZIP

config COMP_GZIP
    bool "Gzip"
    select NEED_ZLIB

config COMP_XZ
    bool "XZ"
    select NEED_LZMA

endchoice

config NEED_ZLIB
    bool

config NEED_LZMA
    bool
"#,
        );
        let gzip = eng.sym_id("COMP_GZIP").unwrap();
        let xz = eng.sym_id("COMP_XZ").unwrap();
        let zlib = eng.sym_id("NEED_ZLIB").unwrap();
        let lzma = eng.sym_id("NEED_LZMA").unwrap();

        let mut user = parse_config_map("CONFIG_COMP_GZIP=y\n# CONFIG_COMP_XZ is not set\n");
        let mut ch_user = eng.load_choice_user_from_values(&user);
        let st0 = eng.evaluate(&user, &ch_user);
        assert_eq!(st0.syms[gzip].tri, Tri::Yes);
        assert_eq!(st0.syms[xz].tri, Tri::No);
        assert_eq!(st0.syms[zlib].tri, Tri::Yes);
        assert_eq!(st0.syms[lzma].tri, Tri::No);

        // Cannot uncheck active radio button directly
        assert!(eng.can_set_tri(&st0, gzip, Tri::No).is_err());

        // Selecting XZ turns off GZIP, drops NEED_ZLIB, and enables NEED_LZMA!
        let (st1, _) = eng.apply_user_change(&st0, &mut user, &mut ch_user, xz, "y").unwrap();
        assert_eq!(st1.syms[gzip].tri, Tri::No);
        assert_eq!(st1.syms[xz].tri, Tri::Yes);
        assert_eq!(st1.syms[zlib].tri, Tri::No);
        assert_eq!(st1.syms[lzma].tri, Tri::Yes);
    }

    #[test]
    fn conditional_select_with_tristate_comparison_works() {
        let eng = engine_from(
            "kc-cond-cmp",
            r#"
config MODULES
    modules
    bool
    default y

config APP
    tristate "App"
    select PROCD if PROCD_SELINUX<APP

config PROCD
    tristate "procd"

config PROCD_SELINUX
    tristate "procd-selinux"
"#,
        );
        let _app = eng.sym_id("APP").unwrap();
        let procd = eng.sym_id("PROCD").unwrap();
        let selinux = eng.sym_id("PROCD_SELINUX").unwrap();

        let mut user = parse_config_map("CONFIG_APP=y\n# CONFIG_PROCD is not set\n# CONFIG_PROCD_SELINUX is not set\n");
        let mut ch = HashMap::new();
        let st = eng.evaluate(&user, &ch);
        // PROCD_SELINUX (n=0) < APP (y=2) => true => PROCD selected and locked!
        assert_eq!(st.syms[procd].tri, Tri::Yes);
        assert!(st.syms[procd].locked);

        // Enable PROCD_SELINUX=y -> PROCD_SELINUX (2) < APP (2) is false -> PROCD unlocked!
        let (st2, _) = eng.apply_user_change(&st, &mut user, &mut ch, selinux, "y").unwrap();
        assert_eq!(st2.syms[procd].tri, Tri::No);
        assert!(!st2.syms[procd].locked);
    }

    #[test]
    fn comment_depends_does_not_leak_to_parent_menu() {
        let eng = engine_from(
            "kc-comment-dep",
            r#"
menu "Top"
comment "Hidden note"
    depends on NONEXISTENT
config ITEM
    bool "Visible Item"
endmenu
"#,
        );
        let item = eng.sym_id("ITEM").unwrap();
        let st = eng.evaluate(&HashMap::new(), &HashMap::new());
        assert!(st.visible[item], "comment depends must not hide enclosing menu");
    }

    #[test]
    fn imply_and_range_validation() {
        let eng = engine_from(
            "kc-imply-range",
            r#"
config A
    bool "A"
    imply B

config B
    bool "B"

config COUNT
    int "Count"
    range 2 10
    default 4
"#,
        );
        let a = eng.sym_id("A").unwrap();
        let b = eng.sym_id("B").unwrap();
        let count = eng.sym_id("COUNT").unwrap();

        let mut user = HashMap::new();
        let mut ch = HashMap::new();
        let st0 = eng.evaluate(&user, &ch);
        let (st1, _) = eng.apply_user_change(&st0, &mut user, &mut ch, a, "y").unwrap();
        // B is implied to y, AND unlike select, B is NOT locked so user can turn it off!
        assert_eq!(st1.syms[b].tri, Tri::Yes);
        assert!(!st1.syms[b].locked);
        let (st2, _) = eng.apply_user_change(&st1, &mut user, &mut ch, b, "n").unwrap();
        assert_eq!(st2.syms[b].tri, Tri::No);

        assert!(eng.validate_scalar(&st2, count, "1").is_err());
        assert!(eng.validate_scalar(&st2, count, "11").is_err());
        assert_eq!(eng.validate_scalar(&st2, count, "5").unwrap(), "5");
    }

    #[test]
    fn real_immortal_kconfig_select_locking_check_readonly() {
        let src = Path::new("/home/ikun/openwrt/srcs/immortal");
        if !src.join("Config.in").is_file() || !src.join(".config").is_file() {
            return;
        }
        let eng = KconfigEngine::parse(src).unwrap();
        assert!(eng.items.len() > 15_000, "items={}", eng.items.len());
        let cfg_text = fs::read_to_string(src.join(".config")).unwrap();
        let user = parse_config_map(&cfg_text);
        let ch_user = eng.load_choice_user_from_values(&user);
        let st = eng.evaluate(&user, &ch_user);
        // PACKAGE_libc is selected by almost every enabled package -> must be locked!
        if let Some(libc_id) = eng.sym_id("PACKAGE_libc") {
            assert_eq!(st.syms[libc_id].tri, Tri::Yes);
            assert!(st.syms[libc_id].locked, "PACKAGE_libc should be locked by active selectors");
            assert!(!st.syms[libc_id].active_selectors.is_empty());
            assert!(eng.can_set_tri(&st, libc_id, Tri::No).is_err());
        }
    }
}
