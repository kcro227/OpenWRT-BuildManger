use anyhow::{Context, Result};
use owbm_core::config::get_current_owrt_target_at;
use owbm_core::constants::{SRCS_DIR, TARGETS_DIR};
use owbm_core::kconfig::{
    parse_config_map, run_conf_olddefconfig, write_config_batch, KKind, KState, KconfigEngine, Tri,
};
use owbm_core::owrt::{archive_config, is_dirty};
use owbm_protocol::kconfig_dto::{
    KconfigBreadcrumbDto, KconfigChangeResponse, KconfigChangedEntryDto, KconfigItemDto,
    KconfigMenuContentDto, KconfigMenuNodeDto, KconfigSearchResponse, KconfigSessionInfoDto,
    KconfigSymbolDetailDto, KconfigSymbolRefDto, KconfigSyncResponse,
};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

pub struct KconfigSession {
    pub owbm_target: String,
    pub src_dir: PathBuf,
    pub config_path: PathBuf,
    pub engine: KconfigEngine,
    pub user_values: HashMap<String, String>,
    pub choice_user: HashMap<usize, usize>,
    pub state: KState,
    path_to_id: HashMap<Vec<String>, String>,
    id_to_path: HashMap<String, Vec<String>>,
    menu_meta: HashMap<Vec<String>, (String, usize, bool)>,
    children_map: HashMap<Vec<String>, Vec<Vec<String>>>,
    direct_items: HashMap<Vec<String>, Vec<usize>>,
}

impl KconfigSession {
    pub fn open(root: &Path, owbm_target: &str) -> Result<Self> {
        let src_dir = root.join(SRCS_DIR).join(owbm_target);
        if !src_dir.is_dir() {
            anyhow::bail!("源码目录 '{}' 不存在，请先初始化源码", src_dir.display());
        }
        let config_path = src_dir.join(".config");
        let engine = KconfigEngine::parse(&src_dir)
            .with_context(|| format!("解析 {} 的 Kconfig 树失败", src_dir.display()))?;

        let mut menu_meta: HashMap<Vec<String>, (String, usize, bool)> = HashMap::new();
        menu_meta.insert(Vec::new(), ("主配置菜单".to_string(), 0, false));

        for m in &engine.menus {
            menu_meta
                .entry(m.path.clone())
                .or_insert_with(|| (m.title.clone(), m.order, m.is_choice));
            for depth in 1..m.path.len() {
                let prefix = m.path[..depth].to_vec();
                let title = prefix.last().cloned().unwrap_or_default();
                menu_meta
                    .entry(prefix)
                    .or_insert_with(|| (title, m.order, false));
            }
        }

        let mut direct_items: HashMap<Vec<String>, Vec<usize>> = HashMap::new();
        for (idx, item) in engine.items.iter().enumerate() {
            for depth in 1..=item.path.len() {
                let prefix = item.path[..depth].to_vec();
                let title = prefix.last().cloned().unwrap_or_default();
                menu_meta
                    .entry(prefix)
                    .or_insert_with(|| (title, item.order, false));
            }
            direct_items.entry(item.path.clone()).or_default().push(idx);
        }

        for list in direct_items.values_mut() {
            list.sort_by_key(|&i| engine.items[i].order);
        }

        let mut children_map: HashMap<Vec<String>, Vec<Vec<String>>> = HashMap::new();
        for path in menu_meta.keys() {
            if path.is_empty() {
                continue;
            }
            let parent = path[..path.len() - 1].to_vec();
            children_map.entry(parent).or_default().push(path.clone());
        }

        for list in children_map.values_mut() {
            list.sort_by(|a, b| {
                let oa = menu_meta.get(a).map(|x| x.1).unwrap_or(usize::MAX);
                let ob = menu_meta.get(b).map(|x| x.1).unwrap_or(usize::MAX);
                oa.cmp(&ob).then_with(|| a.cmp(b))
            });
        }

        let mut path_to_id = HashMap::new();
        let mut id_to_path = HashMap::new();
        path_to_id.insert(Vec::new(), "root".to_string());
        id_to_path.insert("root".to_string(), Vec::new());

        let mut counter = 0usize;
        let mut stack: Vec<Vec<String>> = children_map
            .get(&Vec::new())
            .cloned()
            .unwrap_or_default();
        stack.reverse();
        while let Some(p) = stack.pop() {
            let id = format!("m{counter}");
            counter += 1;
            path_to_id.insert(p.clone(), id.clone());
            id_to_path.insert(id, p.clone());
            if let Some(ch) = children_map.get(&p) {
                for c in ch.iter().rev() {
                    stack.push(c.clone());
                }
            }
        }

        let mut session = Self {
            owbm_target: owbm_target.to_string(),
            src_dir,
            config_path,
            engine,
            user_values: HashMap::new(),
            choice_user: HashMap::new(),
            state: KState::default(),
            path_to_id,
            id_to_path,
            menu_meta,
            children_map,
            direct_items,
        };
        session.reload_config()?;
        Ok(session)
    }

    pub fn reload_config(&mut self) -> Result<()> {
        let text = if self.config_path.is_file() {
            fs::read_to_string(&self.config_path)
                .with_context(|| format!("读取 {} 失败", self.config_path.display()))?
        } else {
            String::new()
        };
        self.user_values = parse_config_map(&text);
        self.choice_user = self.engine.load_choice_user_from_values(&self.user_values);
        self.state = self.engine.evaluate(&self.user_values, &self.choice_user);
        Ok(())
    }

    pub fn is_dirty(&self, root: &Path) -> bool {
        let Ok(Some(owrt)) = get_current_owrt_target_at(root) else {
            return false;
        };
        let arc = archive_config(&root.join(TARGETS_DIR), &self.owbm_target, &owrt);
        is_dirty(&self.config_path, &arc).unwrap_or(false)
    }

    pub fn session_info(&self, root: &Path) -> KconfigSessionInfoDto {
        let owrt_target = get_current_owrt_target_at(root)
            .ok()
            .flatten()
            .map(|t| t.id())
            .unwrap_or_default();
        let (vis_counts, en_counts) = self.compute_menu_counts();
        let visible_items = self.state.visible.iter().filter(|&&v| v).count();
        let root_menus = self.build_child_menus(&Vec::new(), &vis_counts, &en_counts);
        let root_items = self.build_direct_items(&Vec::new());

        KconfigSessionInfoDto {
            owbm_target: self.owbm_target.clone(),
            owrt_target,
            total_items: self.engine.items.len(),
            visible_items,
            total_menus: vis_counts.len().saturating_sub(1),
            dirty: self.is_dirty(root),
            root_menus,
            root_items,
        }
    }

    pub fn menu_content(&self, menu_id: &str) -> Result<KconfigMenuContentDto> {
        let path = self
            .id_to_path
            .get(menu_id)
            .ok_or_else(|| anyhow::anyhow!("未找到菜单 '{}'", menu_id))?;

        let (vis_counts, en_counts) = self.compute_menu_counts();
        let title = self
            .menu_meta
            .get(path)
            .map(|x| x.0.clone())
            .unwrap_or_else(|| "主配置菜单".into());

        let mut breadcrumbs = vec![KconfigBreadcrumbDto {
            menu_id: "root".to_string(),
            title: "主配置菜单".to_string(),
        }];
        for depth in 1..=path.len() {
            let prefix = path[..depth].to_vec();
            let id = self
                .path_to_id
                .get(&prefix)
                .cloned()
                .unwrap_or_else(|| "root".into());
            let t = self
                .menu_meta
                .get(&prefix)
                .map(|x| x.0.clone())
                .unwrap_or_else(|| prefix.last().cloned().unwrap_or_default());
            breadcrumbs.push(KconfigBreadcrumbDto {
                menu_id: id,
                title: t,
            });
        }

        let submenus = self.build_child_menus(path, &vis_counts, &en_counts);
        let items = self.build_direct_items(path);

        Ok(KconfigMenuContentDto {
            menu_id: menu_id.to_string(),
            title,
            breadcrumbs,
            submenus,
            items,
        })
    }

    pub fn search(&self, query: &str, limit: usize, include_hidden: bool) -> KconfigSearchResponse {
        let q = query.trim();
        let q_lower = q.to_ascii_lowercase();
        let q_no_cfg = q_lower.strip_prefix("config_").unwrap_or(&q_lower);

        if q_lower.is_empty() {
            return KconfigSearchResponse {
                query: q.to_string(),
                total_matches: 0,
                items: Vec::new(),
            };
        }

        let mut scored: Vec<(u8, usize)> = Vec::new();
        for (idx, item) in self.engine.items.iter().enumerate() {
            let vis = self.state.visible.get(idx).copied().unwrap_or(false);
            if !include_hidden && !vis {
                continue;
            }
            let sym_l = item.symbol.to_ascii_lowercase();
            let prompt_l = item.prompt.to_ascii_lowercase();
            let rank = if sym_l == q_no_cfg {
                0
            } else if sym_l.starts_with(q_no_cfg) {
                1
            } else if sym_l.contains(q_no_cfg) {
                2
            } else if prompt_l.contains(&q_lower) {
                3
            } else {
                continue;
            };
            let vis_bias = if vis { 0 } else { 10 };
            scored.push((rank + vis_bias, idx));
        }

        scored.sort_by_key(|&(rank, idx)| (rank, self.engine.items[idx].order));
        let total_matches = scored.len();
        let cap = limit.clamp(1, 500);
        let items = scored
            .into_iter()
            .take(cap)
            .map(|(_, idx)| self.item_to_dto(idx))
            .collect();

        KconfigSearchResponse {
            query: q.to_string(),
            total_matches,
            items,
        }
    }

    pub fn symbol_detail(&self, symbol_raw: &str) -> Result<KconfigSymbolDetailDto> {
        let sym = normalize_symbol(symbol_raw);
        let idx = self
            .engine
            .sym_id(sym)
            .ok_or_else(|| anyhow::anyhow!("未找到配置符号 '{}'", sym))?;
        let item = &self.engine.items[idx];
        let st = &self.state.syms[idx];
        let range = self.engine.active_range(&self.state, idx);

        let mut seen_sel = HashSet::new();
        let selects: Vec<KconfigSymbolRefDto> = item
            .selects
            .iter()
            .filter(|e| seen_sel.insert(e.target))
            .map(|e| self.sym_ref_dto(e.target, None))
            .collect();

        let active_selectors: Vec<KconfigSymbolRefDto> = st
            .active_selectors
            .iter()
            .map(|(src, contrib)| self.sym_ref_dto(*src, Some(contrib.as_str().to_string())))
            .collect();

        let active_impliers: Vec<KconfigSymbolRefDto> = st
            .active_impliers
            .iter()
            .map(|(src, contrib)| self.sym_ref_dto(*src, Some(contrib.as_str().to_string())))
            .collect();

        let mut seen_rev = HashSet::new();
        let rev_selects: Vec<KconfigSymbolRefDto> = item
            .rev_selects
            .iter()
            .filter(|e| seen_rev.insert(e.source))
            .map(|e| self.sym_ref_dto(e.source, None))
            .collect();

        Ok(KconfigSymbolDetailDto {
            item: self.item_to_dto(idx),
            help: item.help.clone(),
            depends_text: item.depends_text.clone(),
            default_text: item.default_text.clone(),
            range_min: range.map(|(lo, _)| lo),
            range_max: range.map(|(_, hi)| hi),
            selects,
            active_selectors,
            active_impliers,
            rev_selects,
        })
    }

    pub fn toggle_symbol(&mut self, root: &Path, symbol_raw: &str) -> Result<KconfigChangeResponse> {
        let sym = normalize_symbol(symbol_raw);
        let idx = self
            .engine
            .sym_id(sym)
            .ok_or_else(|| anyhow::anyhow!("未找到配置符号 '{}'", sym))?;
        let next = self
            .engine
            .next_allowed_tri(&self.state, idx)
            .map_err(|e| anyhow::anyhow!(e))?;
        self.apply_value_inner(root, idx, next.as_str())
    }

    pub fn set_symbol_value(
        &mut self,
        root: &Path,
        symbol_raw: &str,
        value: &str,
    ) -> Result<KconfigChangeResponse> {
        let sym = normalize_symbol(symbol_raw);
        let idx = self
            .engine
            .sym_id(sym)
            .ok_or_else(|| anyhow::anyhow!("未找到配置符号 '{}'", sym))?;
        self.apply_value_inner(root, idx, value)
    }

    pub fn sync_olddefconfig(&mut self, root: &Path) -> Result<KconfigSyncResponse> {
        let output = run_conf_olddefconfig(&self.src_dir, &self.config_path)?;
        self.reload_config()?;
        Ok(KconfigSyncResponse {
            ok: true,
            message: "已执行 scripts/config/conf --olddefconfig 并刷新会话状态".into(),
            output,
            dirty: self.is_dirty(root),
        })
    }

    fn apply_value_inner(
        &mut self,
        root: &Path,
        sym_id: usize,
        value: &str,
    ) -> Result<KconfigChangeResponse> {
        let mut next_user = self.user_values.clone();
        let mut next_choice = self.choice_user.clone();
        let (new_state, report) = self
            .engine
            .apply_user_change(&self.state, &mut next_user, &mut next_choice, sym_id, value)
            .map_err(|e| anyhow::anyhow!(e))?;

        let existing = if self.config_path.is_file() {
            fs::read_to_string(&self.config_path)
                .with_context(|| format!("读取 {} 失败", self.config_path.display()))?
        } else {
            String::new()
        };
        let updated = write_config_batch(&existing, &report.changed_entries)?;
        fs::write(&self.config_path, updated)
            .with_context(|| format!("写入 {} 失败", self.config_path.display()))?;

        self.user_values = next_user;
        self.choice_user = next_choice;
        self.state = new_state;

        let item_dto = self.item_to_dto(sym_id);
        let changed_entries = report
            .changed_entries
            .into_iter()
            .map(|(key, value)| KconfigChangedEntryDto { key, value })
            .collect();

        Ok(KconfigChangeResponse {
            symbol: item_dto.symbol.clone(),
            new_value: item_dto.value.clone(),
            changed_entries,
            auto_enabled: report.auto_enabled,
            auto_disabled: report.auto_disabled,
            dirty: self.is_dirty(root),
            item: item_dto,
        })
    }

    fn compute_menu_counts(&self) -> (HashMap<Vec<String>, usize>, HashMap<Vec<String>, usize>) {
        let mut vis_counts: HashMap<Vec<String>, usize> = HashMap::new();
        let mut en_counts: HashMap<Vec<String>, usize> = HashMap::new();

        for (idx, item) in self.engine.items.iter().enumerate() {
            if !self.state.visible.get(idx).copied().unwrap_or(false) {
                continue;
            }
            let st = &self.state.syms[idx];
            let is_enabled = if item.kind.is_tri() {
                st.tri != Tri::No
            } else {
                !st.value.is_empty() && st.value != "\"\""
            };
            for depth in 0..=item.path.len() {
                let prefix = item.path[..depth].to_vec();
                *vis_counts.entry(prefix.clone()).or_insert(0) += 1;
                if is_enabled {
                    *en_counts.entry(prefix).or_insert(0) += 1;
                }
            }
        }
        (vis_counts, en_counts)
    }

    fn build_child_menus(
        &self,
        parent: &[String],
        vis_counts: &HashMap<Vec<String>, usize>,
        en_counts: &HashMap<Vec<String>, usize>,
    ) -> Vec<KconfigMenuNodeDto> {
        let parent_vec = parent.to_vec();
        let parent_id = self.path_to_id.get(&parent_vec).cloned();
        let Some(children) = self.children_map.get(&parent_vec) else {
            return Vec::new();
        };

        let mut out = Vec::new();
        for child_path in children {
            let vc = vis_counts.get(child_path).copied().unwrap_or(0);
            if vc == 0 {
                continue;
            }
            let ec = en_counts.get(child_path).copied().unwrap_or(0);
            let menu_id = self
                .path_to_id
                .get(child_path)
                .cloned()
                .unwrap_or_else(|| "root".into());
            let (title, _, is_choice) = self
                .menu_meta
                .get(child_path)
                .cloned()
                .unwrap_or_else(|| (child_path.last().cloned().unwrap_or_default(), 0, false));
            let has_children = self
                .children_map
                .get(child_path)
                .map(|sub| sub.iter().any(|p| vis_counts.get(p).copied().unwrap_or(0) > 0))
                .unwrap_or(false);

            out.push(KconfigMenuNodeDto {
                menu_id,
                parent_id: parent_id.clone(),
                title,
                path: child_path.clone(),
                is_choice,
                visible_item_count: vc,
                enabled_item_count: ec,
                has_children,
            });
        }
        out
    }

    fn build_direct_items(&self, path: &[String]) -> Vec<KconfigItemDto> {
        let key = path.to_vec();
        let Some(indices) = self.direct_items.get(&key) else {
            return Vec::new();
        };
        indices
            .iter()
            .copied()
            .filter(|&idx| self.state.visible.get(idx).copied().unwrap_or(false))
            .map(|idx| self.item_to_dto(idx))
            .collect()
    }

    fn item_to_dto(&self, idx: usize) -> KconfigItemDto {
        let item = &self.engine.items[idx];
        let st = &self.state.syms[idx];
        let visible = self.state.visible.get(idx).copied().unwrap_or(false);
        let menu_id = self
            .path_to_id
            .get(&item.path)
            .cloned()
            .unwrap_or_else(|| "root".into());
        let (choice_title, choice_optional) = match item.choice_id {
            Some(cid) => {
                let ch = &self.engine.choices[cid];
                (Some(ch.title.clone()), ch.optional)
            }
            None => (None, false),
        };
        let badge = format_badge(item.kind, item.choice_id.is_some(), st.tri, st.locked, &st.value);

        KconfigItemDto {
            symbol: item.symbol.clone(),
            prompt: if item.prompt.is_empty() {
                item.symbol.clone()
            } else {
                item.prompt.clone()
            },
            kind: item.kind.as_str().to_string(),
            value: st.value.clone(),
            tri: st.tri.as_str().to_string(),
            badge,
            visible,
            locked: st.locked,
            lock_reason: st.lock_reason.clone(),
            is_choice_member: item.choice_id.is_some(),
            choice_title,
            choice_optional,
            min_tri: st.min_tri.as_str().to_string(),
            max_tri: st.max_tri.as_str().to_string(),
            menu_id,
            menu_path: item.path.clone(),
        }
    }

    fn sym_ref_dto(&self, idx: usize, contrib: Option<String>) -> KconfigSymbolRefDto {
        let item = &self.engine.items[idx];
        let st = &self.state.syms[idx];
        let menu_id = self
            .path_to_id
            .get(&item.path)
            .cloned()
            .unwrap_or_else(|| "root".into());
        KconfigSymbolRefDto {
            symbol: item.symbol.clone(),
            prompt: if item.prompt.is_empty() {
                item.symbol.clone()
            } else {
                item.prompt.clone()
            },
            tri: st.tri.as_str().to_string(),
            menu_id,
            menu_path: item.path.clone(),
            contrib,
        }
    }
}

fn normalize_symbol(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed.strip_prefix("CONFIG_").unwrap_or(trimmed)
}

fn format_badge(kind: KKind, is_choice: bool, tri: Tri, locked: bool, value: &str) -> String {
    if is_choice {
        return if tri == Tri::Yes { "(•)" } else { "( )" }.to_string();
    }
    if kind.is_tri() {
        if locked {
            return match tri {
                Tri::Yes => "-*-",
                Tri::Mod => "-M-",
                Tri::No => "- -",
            }
            .to_string();
        }
        return match (kind, tri) {
            (KKind::Bool, Tri::Yes) => "[*]",
            (KKind::Bool, _) => "[ ]",
            (_, Tri::Yes) => "<*>",
            (_, Tri::Mod) => "<M>",
            (_, Tri::No) => "< >",
        }
        .to_string();
    }
    let clean = value.trim_matches('"');
    if clean.is_empty() {
        "()".to_string()
    } else {
        format!("({clean})")
    }
}
