use std::collections::{HashMap, HashSet};

use rusqlite::{OptionalExtension, params};
use tern_bot_proto::{DispatchSummary, RunSummary, TaskSummary};

use crate::paths::now_unix_ms;

use super::Db;

pub const MAX_HELPER_DEPTH: i64 = 3;

#[derive(Clone, Debug)]
pub struct NewTaskInput {
    pub run_id: String,
    pub title: String,
    pub spec: String,
    pub target_host: String,
    pub repo_path: Option<String>,
    pub agent: Option<String>,
    pub worktree_mode: String,
    pub deps: Vec<String>,
    pub depth: i64,
    pub auto_dispatch: bool,
    pub item_id: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct NewDispatchInput {
    pub id: String,
    pub run_id: String,
    pub task_id: String,
    pub creator_dispatch_id: Option<String>,
    pub target_host: String,
    pub ownership: String,
    pub remote_dispatch_id: Option<String>,
    pub agent: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub execution_mode: String,
    pub tern_session_name: Option<String>,
    pub tern_pane_id: Option<u64>,
    pub worktree_path: Option<String>,
    pub git_branch: Option<String>,
    pub prompt_file: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SettleDispatchResult {
    pub dispatch: DispatchSummary,
    pub task: TaskSummary,
    pub newly_ready_tasks: Vec<TaskSummary>,
    pub auto_dispatch_tasks: Vec<TaskSummary>,
}

fn short_id(prefix: &str) -> String {
    let raw = uuid::Uuid::new_v4().simple().to_string();
    format!("{prefix}_{}", &raw[..12])
}

impl Db {
    pub fn create_run(
        &self,
        bot_id: &str,
        origin_chat_id: Option<&str>,
        objective: &str,
        cwd: &str,
    ) -> Result<RunSummary, String> {
        self.create_run_with_worker_profile(bot_id, origin_chat_id, objective, cwd, None, None, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_run_with_worker_profile(
        &self,
        bot_id: &str,
        origin_chat_id: Option<&str>,
        objective: &str,
        cwd: &str,
        worker_agent: Option<&str>,
        worker_model: Option<&str>,
        worker_effort: Option<&str>,
    ) -> Result<RunSummary, String> {
        let trimmed = objective.trim();
        if trimmed.is_empty() {
            return Err("invalid_params: objective cannot be empty".into());
        }
        let id = short_id("run");
        let now = now_unix_ms();
        {
            let conn = self.conn();
            conn.execute(
                "INSERT INTO runs (
                    id, bot_id, origin_chat_id, objective, cwd, status,
                    worker_agent, worker_model, worker_effort, created_at
                 ) VALUES (?1,?2,?3,?4,?5,'active',?6,?7,?8,?9)",
                params![
                    id,
                    bot_id,
                    origin_chat_id,
                    trimmed,
                    cwd,
                    worker_agent,
                    worker_model,
                    worker_effort,
                    now
                ],
            )
            .map_err(|e| format!("insert run failed: {e}"))?;
        }
        self.get_run_detail(&id)?
            .ok_or_else(|| "run_missing_after_create".into())
    }

    pub fn set_run_origin_chat(&self, run_id: &str, chat_id: &str) -> Result<(), String> {
        let conn = self.conn();
        conn.execute(
            "UPDATE runs SET origin_chat_id = ?1 WHERE id = ?2",
            params![chat_id, run_id],
        )
        .map_err(|e| format!("update run origin_chat_id failed: {e}"))?;
        Ok(())
    }

    pub fn list_runs_compact(
        &self,
        bot_slug: Option<&str>,
        status_filter: Option<&str>,
    ) -> Result<Vec<RunSummary>, String> {
        let conn = self.conn();
        let mut sql = String::from(
            "SELECT r.id, r.bot_id, b.host_name || '/' || b.slug, r.objective, r.cwd, r.status,
                    r.worker_agent, r.worker_model, r.worker_effort, r.created_at, r.settled_at
             FROM runs r JOIN bots b ON b.id = r.bot_id WHERE 1=1",
        );
        let mut param_vals: Vec<String> = Vec::new();
        if let Some(slug) = bot_slug {
            sql.push_str(" AND b.slug = ?");
            param_vals.push(slug.to_string());
        }
        if let Some(st) = status_filter {
            sql.push_str(" AND r.status = ?");
            param_vals.push(st.to_string());
        }
        sql.push_str(" ORDER BY r.created_at DESC LIMIT 40");
        let mut runs = {
            let mut stmt = conn
                .prepare(&sql)
                .map_err(|e| format!("prepare list_runs_compact failed: {e}"))?;
            let rows = stmt
                .query_map(rusqlite::params_from_iter(param_vals.iter()), |r| {
                    Ok(RunSummary {
                        id: r.get(0)?,
                        bot_id: r.get(1)?,
                        bot_ref: r.get(2)?,
                        objective: r.get(3)?,
                        cwd: r.get(4)?,
                        status: r.get(5)?,
                        worker_agent: r.get(6)?,
                        worker_model: r.get(7)?,
                        worker_effort: r.get(8)?,
                        created_at: r.get(9)?,
                        settled_at: r.get(10)?,
                        tasks: Vec::new(),
                        dispatches: Vec::new(),
                    })
                })
                .map_err(|e| format!("query list_runs_compact failed: {e}"))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.map_err(|e| format!("read compact run row failed: {e}"))?);
            }
            out
        };
        if runs.is_empty() {
            return Ok(runs);
        }
        let placeholders = vec!["?"; runs.len()].join(",");
        let run_ids: Vec<String> = runs.iter().map(|r| r.id.clone()).collect();

        // Bulk load tasks without spec/result_summary.
        let mut tasks_by_run: HashMap<String, Vec<TaskSummary>> = HashMap::new();
        {
            let tsql = format!(
                "SELECT id, run_id, title, target_host, repo_path, agent, worktree_mode,
                        status, depth, auto_dispatch, item_id
                 FROM tasks
                 WHERE run_id IN ({placeholders})
                 ORDER BY rowid ASC"
            );
            let mut stmt = conn
                .prepare(&tsql)
                .map_err(|e| format!("prepare compact tasks failed: {e}"))?;
            let rows = stmt
                .query_map(rusqlite::params_from_iter(run_ids.iter()), |r| {
                    let ad: i64 = r.get(9)?;
                    Ok(TaskSummary {
                        id: r.get(0)?,
                        run_id: r.get(1)?,
                        title: r.get(2)?,
                        spec: String::new(),
                        target_host: r.get(3)?,
                        repo_path: r.get(4)?,
                        agent: r.get(5)?,
                        worktree_mode: r.get(6)?,
                        status: r.get(7)?,
                        depth: r.get(8)?,
                        auto_dispatch: ad != 0,
                        result_summary: None,
                        item_id: r.get(10)?,
                        deps: Vec::new(),
                    })
                })
                .map_err(|e| format!("query compact tasks failed: {e}"))?;
            for r in rows {
                let t = r.map_err(|e| format!("read compact task row failed: {e}"))?;
                tasks_by_run.entry(t.run_id.clone()).or_default().push(t);
            }
        }

        // Bulk load task_deps for those runs.
        let mut deps_by_task: HashMap<String, Vec<String>> = HashMap::new();
        {
            let dsql = format!(
                "SELECT td.task_id, td.dep_task_id
                 FROM task_deps td
                 JOIN tasks t ON t.id = td.task_id
                 WHERE t.run_id IN ({placeholders})
                 ORDER BY td.dep_task_id ASC"
            );
            let mut stmt = conn
                .prepare(&dsql)
                .map_err(|e| format!("prepare compact task_deps failed: {e}"))?;
            let rows = stmt
                .query_map(rusqlite::params_from_iter(run_ids.iter()), |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(|e| format!("query compact task_deps failed: {e}"))?;
            for r in rows {
                let (tid, dep) = r.map_err(|e| format!("read compact task_dep failed: {e}"))?;
                deps_by_task.entry(tid).or_default().push(dep);
            }
        }

        for run in &mut runs {
            let mut tasks = tasks_by_run.remove(&run.id).unwrap_or_default();
            for t in &mut tasks {
                t.deps = deps_by_task.remove(&t.id).unwrap_or_default();
            }
            run.tasks = tasks;
        }
        Ok(runs)
    }

    pub fn list_runs(
        &self,
        bot_slug: Option<&str>,
        status_filter: Option<&str>,
    ) -> Result<Vec<RunSummary>, String> {
        let ids: Vec<String> = {
            let conn = self.conn();
            let mut sql = String::from(
                "SELECT r.id FROM runs r JOIN bots b ON b.id = r.bot_id WHERE 1=1",
            );
            let mut param_vals: Vec<String> = Vec::new();
            if let Some(slug) = bot_slug {
                sql.push_str(" AND b.slug = ?");
                param_vals.push(slug.to_string());
            }
            if let Some(st) = status_filter {
                sql.push_str(" AND r.status = ?");
                param_vals.push(st.to_string());
            }
            sql.push_str(" ORDER BY r.created_at DESC LIMIT 40");
            let mut stmt = conn
                .prepare(&sql)
                .map_err(|e| format!("prepare list_runs failed: {e}"))?;
            let rows = stmt
                .query_map(rusqlite::params_from_iter(param_vals.iter()), |r| r.get(0))
                .map_err(|e| format!("query list_runs failed: {e}"))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.map_err(|e| format!("read run id failed: {e}"))?);
            }
            out
        };
        let mut runs = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(r) = self.get_run_detail(&id)? {
                runs.push(r);
            }
        }
        Ok(runs)
    }

    pub fn get_run_detail(&self, run_id: &str) -> Result<Option<RunSummary>, String> {
        let mut run = {
            let conn = self.conn();
            let opt = conn
                .query_row(
                    "SELECT r.id, r.bot_id, b.host_name || '/' || b.slug, r.objective, r.cwd, r.status,
                            r.worker_agent, r.worker_model, r.worker_effort, r.created_at, r.settled_at
                     FROM runs r JOIN bots b ON b.id = r.bot_id
                     WHERE r.id = ?1",
                    [run_id],
                    |r| {
                        Ok(RunSummary {
                            id: r.get(0)?,
                            bot_id: r.get(1)?,
                            bot_ref: r.get(2)?,
                            objective: r.get(3)?,
                            cwd: r.get(4)?,
                            status: r.get(5)?,
                            worker_agent: r.get(6)?,
                            worker_model: r.get(7)?,
                            worker_effort: r.get(8)?,
                            created_at: r.get(9)?,
                            settled_at: r.get(10)?,
                            tasks: Vec::new(),
                            dispatches: Vec::new(),
                        })
                    },
                )
                .optional()
                .map_err(|e| format!("query run failed: {e}"))?;
            let Some(r) = opt else {
                return Ok(None);
            };
            r
        };
        run.tasks = self.list_tasks(run_id, false)?;
        run.dispatches = self.list_dispatches(Some(run_id), false)?;
        Ok(Some(run))
    }

    pub fn complete_run(
        &self,
        run_id: &str,
        status: &str,
        force: bool,
    ) -> Result<RunSummary, String> {
        if !matches!(status, "completed" | "failed" | "canceled") {
            return Err(format!("invalid_status: '{status}'"));
        }
        let exists = self.get_run_detail(run_id)?;
        if exists.is_none() {
            return Err(format!("run_not_found: '{run_id}'"));
        }
        {
            let conn = self.conn();
            if !force {
                let unreleased: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM dispatches
                         WHERE run_id = ?1 AND status IN ('spawning','running','waiting_reply','reclaimable')",
                        [run_id],
                        |r| r.get(0),
                    )
                    .unwrap_or(0);
                if unreleased > 0 {
                    return Err(format!(
                        "unreleased_workers_remain: {unreleased} worker(s) still hold panes or are active; release/retain/abandon them or pass --force"
                    ));
                }
            }
            conn.execute(
                "UPDATE runs SET status=?1, settled_at=?2 WHERE id=?3",
                params![status, now_unix_ms(), run_id],
            )
            .map_err(|e| format!("complete run failed: {e}"))?;
        }
        self.get_run_detail(run_id)?
            .ok_or_else(|| "run_missing_after_complete".into())
    }

    pub fn create_task(&self, input: NewTaskInput) -> Result<TaskSummary, String> {
        if input.depth > MAX_HELPER_DEPTH {
            return Err(format!(
                "max_helper_depth_exceeded: helper depth {} exceeds {MAX_HELPER_DEPTH}",
                input.depth
            ));
        }
        if input.title.trim().is_empty() && input.spec.trim().is_empty() {
            return Err("invalid_params: task title or spec required".into());
        }
        let run_exists = self.get_run_detail(&input.run_id)?.is_some();
        if !run_exists {
            return Err(format!("run_not_found: '{}'", input.run_id));
        }
        let id = short_id("tsk");
        let title = if input.title.trim().is_empty() {
            input
                .spec
                .lines()
                .next()
                .unwrap_or("Task")
                .chars()
                .take(72)
                .collect::<String>()
        } else {
            input.title.trim().to_string()
        };

        {
            let conn = self.conn();
            let mut all_deps_succeeded = true;
            for dep in &input.deps {
                if dep == &id {
                    return Err("dependency_cycle: task cannot depend on itself".into());
                }
                let dep_status: Option<String> = conn
                    .query_row(
                        "SELECT status FROM tasks WHERE id=?1 AND run_id=?2",
                        params![dep, input.run_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| format!("check dependency failed: {e}"))?;
                match dep_status {
                    None => return Err(format!("unknown_dependency: '{dep}' in run '{}'", input.run_id)),
                    Some(st) if st != "succeeded" => all_deps_succeeded = false,
                    _ => {}
                }
            }
            let init_status = if all_deps_succeeded { "ready" } else { "pending" };
            conn.execute(
                "INSERT INTO tasks (
                    id, run_id, title, spec, target_host, repo_path, agent, worktree_mode,
                    status, depth, auto_dispatch, item_id
                 ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
                params![
                    id,
                    input.run_id,
                    title,
                    input.spec,
                    input.target_host,
                    input.repo_path,
                    input.agent,
                    input.worktree_mode,
                    init_status,
                    input.depth,
                    if input.auto_dispatch { 1 } else { 0 },
                    input.item_id
                ],
            )
            .map_err(|e| format!("insert task failed: {e}"))?;

            for dep in &input.deps {
                conn.execute(
                    "INSERT INTO task_deps (task_id, dep_task_id) VALUES (?1,?2)",
                    params![id, dep],
                )
                .map_err(|e| format!("insert task_dep failed: {e}"))?;
            }
        }
        self.get_task(&id)?
            .ok_or_else(|| "task_missing_after_create".into())
    }

    pub fn add_task_dependency(&self, task_id: &str, dep_task_id: &str) -> Result<TaskSummary, String> {
        if task_id == dep_task_id {
            return Err("dependency_cycle: task cannot depend on itself".into());
        }
        let task = self
            .get_task(task_id)?
            .ok_or_else(|| format!("task_not_found: '{task_id}'"))?;
        let dep = self
            .get_task(dep_task_id)?
            .ok_or_else(|| format!("unknown_dependency: '{dep_task_id}'"))?;
        if dep.run_id != task.run_id {
            return Err("unknown_dependency: dependency belongs to different run".into());
        }

        // Check whether dep_task_id transitively depends on task_id -> cycle.
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT task_id, dep_task_id FROM task_deps WHERE task_id IN (SELECT id FROM tasks WHERE run_id=?1)")
            .map_err(|e| format!("prepare cycle check failed: {e}"))?;
        let rows = stmt
            .query_map([&task.run_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| format!("query cycle check failed: {e}"))?;
        let mut edges: HashMap<String, Vec<String>> = HashMap::new();
        for r in rows {
            let (t, d) = r.map_err(|e| format!("read dep edge: {e}"))?;
            edges.entry(t).or_default().push(d);
        }
        drop(stmt);

        let mut stack = vec![dep_task_id.to_string()];
        let mut seen = HashSet::new();
        while let Some(cur) = stack.pop() {
            if cur == task_id {
                return Err(format!(
                    "dependency_cycle: adding '{dep_task_id}' -> '{task_id}' creates a cycle"
                ));
            }
            if seen.insert(cur.clone())
                && let Some(nexts) = edges.get(&cur)
            {
                for n in nexts {
                    stack.push(n.clone());
                }
            }
        }

        conn.execute(
            "INSERT OR IGNORE INTO task_deps (task_id, dep_task_id) VALUES (?1,?2)",
            params![task_id, dep_task_id],
        )
        .map_err(|e| format!("insert task_dep failed: {e}"))?;
        if dep.status != "succeeded" && task.status == "ready" {
            conn.execute(
                "UPDATE tasks SET status='pending' WHERE id=?1",
                [task_id],
            )
            .map_err(|e| format!("demote task failed: {e}"))?;
        }
        drop(conn);
        self.get_task(task_id)?
            .ok_or_else(|| "task_missing_after_dep".into())
    }

    pub fn get_task(&self, task_id: &str) -> Result<Option<TaskSummary>, String> {
        let mut t = {
            let conn = self.conn();
            let opt = conn
                .query_row(
                    "SELECT id, run_id, title, spec, target_host, repo_path, agent, worktree_mode,
                            status, depth, auto_dispatch, result_summary, item_id
                     FROM tasks WHERE id = ?1",
                    [task_id],
                    row_to_task_summary,
                )
                .optional()
                .map_err(|e| format!("query task failed: {e}"))?;
            let Some(t) = opt else {
                return Ok(None);
            };
            t
        };
        t.deps = self.list_task_deps(task_id)?;
        Ok(Some(t))
    }

    pub fn list_task_deps(&self, task_id: &str) -> Result<Vec<String>, String> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT dep_task_id FROM task_deps WHERE task_id = ?1 ORDER BY dep_task_id ASC")
            .map_err(|e| format!("prepare task deps failed: {e}"))?;
        let rows = stmt
            .query_map([task_id], |r| r.get(0))
            .map_err(|e| format!("query task deps failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("read dep failed: {e}"))?);
        }
        Ok(out)
    }

    pub fn list_tasks(&self, run_id: &str, ready_only: bool) -> Result<Vec<TaskSummary>, String> {
        let mut out = {
            let conn = self.conn();
            let sql = if ready_only {
                "SELECT id, run_id, title, spec, target_host, repo_path, agent, worktree_mode,
                        status, depth, auto_dispatch, result_summary, item_id
                 FROM tasks WHERE run_id = ?1 AND status = 'ready' ORDER BY rowid ASC"
            } else {
                "SELECT id, run_id, title, spec, target_host, repo_path, agent, worktree_mode,
                        status, depth, auto_dispatch, result_summary, item_id
                 FROM tasks WHERE run_id = ?1 ORDER BY rowid ASC"
            };
            let mut stmt = conn
                .prepare(sql)
                .map_err(|e| format!("prepare tasks failed: {e}"))?;
            let rows = stmt
                .query_map([run_id], row_to_task_summary)
                .map_err(|e| format!("query tasks failed: {e}"))?;
            let mut items = Vec::new();
            for r in rows {
                items.push(r.map_err(|e| format!("read task failed: {e}"))?);
            }
            items
        };
        for t in &mut out {
            t.deps = self.list_task_deps(&t.id)?;
        }
        Ok(out)
    }

    pub fn create_dispatch(&self, input: NewDispatchInput) -> Result<DispatchSummary, String> {
        let now = now_unix_ms();
        {
            let conn = self.conn();
            let active_for_task: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM dispatches WHERE task_id=?1 AND status IN ('spawning','running','waiting_reply')",
                    [&input.task_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if active_for_task > 0 {
                return Err(format!(
                    "task_already_dispatched: task '{}' already has an active dispatch",
                    input.task_id
                ));
            }
            let host_limit: i64 = conn
                .query_row(
                    "SELECT max_concurrent_workers FROM remote_hosts WHERE name=?1",
                    [&input.target_host],
                    |r| r.get(0),
                )
                .optional()
                .unwrap_or(None)
                .unwrap_or(4);
            let active_on_host: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM dispatches WHERE target_host=?1 AND status IN ('spawning','running','waiting_reply')",
                    [&input.target_host],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if active_on_host >= host_limit {
                return Err(format!(
                    "worker_limit_reached: host '{}' already has {active_on_host}/{host_limit} active workers",
                    input.target_host
                ));
            }

            let init_status = if input.execution_mode == "headless" || input.tern_pane_id.is_some() {
                "running"
            } else {
                "spawning"
            };
            conn.execute(
                "INSERT INTO dispatches (
                    id, run_id, task_id, creator_dispatch_id, target_host, ownership,
                    remote_dispatch_id, agent, model, effort, execution_mode, tern_session_name, tern_pane_id,
                    worktree_path, git_branch, status, prompt_file, started_at
                 ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)",
                params![
                    input.id,
                    input.run_id,
                    input.task_id,
                    input.creator_dispatch_id,
                    input.target_host,
                    input.ownership,
                    input.remote_dispatch_id,
                    input.agent,
                    input.model,
                    input.effort,
                    input.execution_mode,
                    input.tern_session_name,
                    input.tern_pane_id.map(|v| v as i64),
                    input.worktree_path,
                    input.git_branch,
                    init_status,
                    input.prompt_file,
                    now
                ],
            )
            .map_err(|e| format!("insert dispatch failed: {e}"))?;

            conn.execute(
                "UPDATE tasks SET status='running' WHERE id=?1 AND status IN ('pending','ready')",
                [&input.task_id],
            )
            .map_err(|e| format!("mark task running failed: {e}"))?;

            if let Ok(Some(item_id)) = conn.query_row(
                "SELECT item_id FROM tasks WHERE id=?1",
                [&input.task_id],
                |r| r.get::<_, Option<i64>>(0),
            ) {
                let lid = short_id("lnk");
                let _ = conn.execute(
                    "INSERT INTO item_links (id, item_id, kind, ref_value, meta_json, created_at)
                     VALUES (?1,?2,'dispatch',?3,?4,?5)",
                    params![lid, item_id, input.id, input.target_host, now],
                );
                let run_bot_id: Option<String> = conn
                    .query_row(
                        "SELECT bot_id FROM runs WHERE id=?1",
                        [&input.run_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .unwrap_or(None);
                if let Some(run_bot_id) = run_bot_id {
                    let has_open_ask: i64 = conn
                        .query_row(
                            "SELECT
                               EXISTS(SELECT 1 FROM item_comments
                                      WHERE item_id=?1 AND ask_json IS NOT NULL AND answered_at IS NULL)
                               OR EXISTS(SELECT 1 FROM mail_messages q
                                      WHERE q.item_id=?1 AND q.msg_type='question'
                                        AND NOT EXISTS(SELECT 1 FROM mail_messages r WHERE r.reply_to_id=q.id))",
                            [item_id],
                            |r| r.get(0),
                        )
                        .unwrap_or(0);
                    let _ = conn.execute(
                        "UPDATE work_items
                         SET status='in_progress', wait_note=NULL, version=version+1, updated_at=?1,
                             waiting_since=NULL, check_back_at=NULL
                         WHERE id=?2 AND owner_bot_id=?3 AND assignee_kind='bot'
                           AND (status='planned' OR (status='waiting' AND ?4=0))",
                        params![now, item_id, run_bot_id, has_open_ask],
                    );
                }
            }
        }
        self.get_dispatch(&input.id)?
            .ok_or_else(|| "dispatch_missing_after_create".into())
    }

    pub fn bind_dispatch_pane(
        &self,
        dispatch_id: &str,
        session_name: Option<&str>,
        pane_id: Option<u64>,
        remote_dispatch_id: Option<&str>,
    ) -> Result<DispatchSummary, String> {
        {
            let conn = self.conn();
            conn.execute(
                "UPDATE dispatches
                 SET tern_session_name = COALESCE(?1, tern_session_name),
                     tern_pane_id = COALESCE(?2, tern_pane_id),
                     remote_dispatch_id = COALESCE(?3, remote_dispatch_id),
                     status = CASE WHEN status='spawning' THEN 'running' ELSE status END
                 WHERE id = ?4",
                params![
                    session_name,
                    pane_id.map(|v| v as i64),
                    remote_dispatch_id,
                    dispatch_id
                ],
            )
            .map_err(|e| format!("bind dispatch pane failed: {e}"))?;
        }
        self.get_dispatch(dispatch_id)?
            .ok_or_else(|| format!("dispatch_not_found: '{dispatch_id}'"))
    }

    pub fn update_dispatch_progress(
        &self,
        dispatch_id: &str,
        status: Option<&str>,
        note: Option<&str>,
    ) -> Result<DispatchSummary, String> {
        {
            let conn = self.conn();
            conn.execute(
                "UPDATE dispatches
                 SET status = COALESCE(?1, status),
                     progress_note = COALESCE(?2, progress_note),
                     progress_at = ?3
                 WHERE id = ?4",
                params![status, note, now_unix_ms(), dispatch_id],
            )
            .map_err(|e| format!("update dispatch progress failed: {e}"))?;
        }
        self.get_dispatch(dispatch_id)?
            .ok_or_else(|| format!("dispatch_not_found: '{dispatch_id}'"))
    }

    pub fn get_dispatch(&self, dispatch_id: &str) -> Result<Option<DispatchSummary>, String> {
        let conn = self.conn();
        conn.query_row(
            "SELECT d.id, d.run_id, d.task_id, t.title, d.creator_dispatch_id, d.target_host,
                    d.ownership, d.remote_dispatch_id, d.agent, d.execution_mode,
                    d.tern_session_name, d.tern_pane_id, d.worktree_path, d.git_branch,
                    d.status, d.progress_note, d.started_at, d.settled_at, d.model, d.effort
             FROM dispatches d
             JOIN tasks t ON t.id = d.task_id
             WHERE d.id = ?1",
            [dispatch_id],
            row_to_dispatch_summary,
        )
        .optional()
        .map_err(|e| format!("query dispatch failed: {e}"))
    }

    pub fn get_active_dispatch_by_pane(&self, pane_id: u64) -> Result<Option<DispatchSummary>, String> {
        let conn = self.conn();
        conn.query_row(
            "SELECT d.id, d.run_id, d.task_id, t.title, d.creator_dispatch_id, d.target_host,
                    d.ownership, d.remote_dispatch_id, d.agent, d.execution_mode,
                    d.tern_session_name, d.tern_pane_id, d.worktree_path, d.git_branch,
                    d.status, d.progress_note, d.started_at, d.settled_at, d.model, d.effort
             FROM dispatches d
             JOIN tasks t ON t.id = d.task_id
             WHERE d.tern_pane_id = ?1
               AND d.status IN ('spawning', 'running', 'waiting_reply')
             ORDER BY d.started_at DESC
             LIMIT 1",
            [pane_id as i64],
            row_to_dispatch_summary,
        )
        .optional()
        .map_err(|e| format!("query active dispatch by pane failed: {e}"))
    }

    pub fn list_dispatches(
        &self,
        run_id: Option<&str>,
        active_only: bool,
    ) -> Result<Vec<DispatchSummary>, String> {
        let conn = self.conn();
        let mut sql = String::from(
            "SELECT d.id, d.run_id, d.task_id, t.title, d.creator_dispatch_id, d.target_host,
                    d.ownership, d.remote_dispatch_id, d.agent, d.execution_mode,
                    d.tern_session_name, d.tern_pane_id, d.worktree_path, d.git_branch,
                    d.status, d.progress_note, d.started_at, d.settled_at, d.model, d.effort
             FROM dispatches d
             JOIN tasks t ON t.id = d.task_id
             WHERE 1=1",
        );
        let mut vals: Vec<String> = Vec::new();
        if let Some(rid) = run_id {
            sql.push_str(" AND d.run_id = ?");
            vals.push(rid.to_string());
        }
        if active_only {
            sql.push_str(" AND d.status IN ('spawning','running','waiting_reply','reclaimable')");
        }
        sql.push_str(" ORDER BY d.started_at DESC LIMIT 60");
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("prepare dispatches failed: {e}"))?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(vals.iter()), row_to_dispatch_summary)
            .map_err(|e| format!("query dispatches failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("read dispatch row: {e}"))?);
        }
        Ok(out)
    }

    pub fn count_active_dispatches_by_host(&self) -> Result<HashMap<String, u32>, String> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT target_host, COUNT(*) FROM dispatches
                 WHERE status IN ('spawning','running','waiting_reply')
                 GROUP BY target_host",
            )
            .map_err(|e| format!("prepare host worker counts failed: {e}"))?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            .map_err(|e| format!("query host worker counts failed: {e}"))?;
        let mut map = HashMap::new();
        for r in rows {
            let (h, c) = r.map_err(|e| format!("read worker count: {e}"))?;
            map.insert(h, c.max(0) as u32);
        }
        Ok(map)
    }

    pub fn settle_dispatch(
        &self,
        dispatch_id: &str,
        outcome: &str,
        summary: &str,
    ) -> Result<SettleDispatchResult, String> {
        if !matches!(outcome, "succeeded" | "failed") {
            return Err(format!("invalid_outcome: '{outcome}'"));
        }
        let existing = self
            .get_dispatch(dispatch_id)?
            .ok_or_else(|| format!("dispatch_not_found: '{dispatch_id}'"))?;
        if existing.settled_at.is_some() {
            return Err(format!("already_settled: dispatch '{dispatch_id}' already settled"));
        }
        let next_dispatch_status = if existing.execution_mode == "headless" {
            "settled"
        } else {
            "reclaimable"
        };
        let now = now_unix_ms();
        let newly_ready_ids: Vec<String>;
        {
            let conn = self.conn();
            conn.execute(
                "UPDATE dispatches SET status=?1, progress_note=?2, settled_at=?3 WHERE id=?4",
                params![next_dispatch_status, summary, now, dispatch_id],
            )
            .map_err(|e| format!("settle dispatch failed: {e}"))?;

            conn.execute(
                "UPDATE tasks SET status=?1, result_summary=?2 WHERE id=?3",
                params![outcome, summary, existing.task_id],
            )
            .map_err(|e| format!("update task on settle failed: {e}"))?;

            if outcome == "succeeded" {
                let mut stmt = conn
                    .prepare(
                        "SELECT id FROM tasks t
                         WHERE t.run_id = ?1 AND t.status = 'pending'
                           AND NOT EXISTS (
                               SELECT 1 FROM task_deps td
                               JOIN tasks dep ON dep.id = td.dep_task_id
                               WHERE td.task_id = t.id AND dep.status != 'succeeded'
                           )",
                    )
                    .map_err(|e| format!("prepare promote tasks failed: {e}"))?;
                let rows = stmt
                    .query_map([&existing.run_id], |r| r.get::<_, String>(0))
                    .map_err(|e| format!("query promote tasks failed: {e}"))?;
                let mut ids = Vec::new();
                for r in rows {
                    ids.push(r.map_err(|e| format!("read ready task id: {e}"))?);
                }
                drop(stmt);
                for tid in &ids {
                    conn.execute("UPDATE tasks SET status='ready' WHERE id=?1", [tid])
                        .map_err(|e| format!("promote task '{tid}' failed: {e}"))?;
                }
                newly_ready_ids = ids;
            } else {
                newly_ready_ids = Vec::new();
            }
        }

        let dispatch = self
            .get_dispatch(dispatch_id)?
            .ok_or_else(|| "dispatch_missing_after_settle".to_string())?;
        let task = self
            .get_task(&existing.task_id)?
            .ok_or_else(|| "task_missing_after_settle".to_string())?;
        let mut newly_ready_tasks = Vec::new();
        let mut auto_dispatch_tasks = Vec::new();
        for tid in newly_ready_ids {
            if let Some(t) = self.get_task(&tid)? {
                if t.auto_dispatch {
                    auto_dispatch_tasks.push(t.clone());
                }
                newly_ready_tasks.push(t);
            }
        }
        Ok(SettleDispatchResult {
            dispatch,
            task,
            newly_ready_tasks,
            auto_dispatch_tasks,
        })
    }

    pub fn fail_dispatch_start(&self, dispatch_id: &str, error: &str) -> Result<(), String> {
        let conn = self.conn();
        let updated = conn
            .execute(
                "UPDATE dispatches SET status='settled', progress_note=?2, settled_at=?3
                 WHERE id=?1 AND status IN ('spawning','running')",
                params![dispatch_id, error, now_unix_ms()],
            )
            .map_err(|e| format!("fail dispatch start failed: {e}"))?;
        if updated == 0 {
            return Ok(());
        }
        conn.execute(
            "UPDATE tasks SET status='failed', result_summary=?2
             WHERE id=(SELECT task_id FROM dispatches WHERE id=?1) AND status='running'",
            params![dispatch_id, error],
        )
        .map_err(|e| format!("fail task on dispatch start failed: {e}"))?;
        Ok(())
    }

    pub fn mark_dispatch_released(
        &self,
        dispatch_id: &str,
        new_status: &str,
    ) -> Result<DispatchSummary, String> {
        {
            let conn = self.conn();
            let updated = conn
                .execute(
                    "UPDATE dispatches
                     SET status=?1, settled_at=COALESCE(settled_at, ?2)
                     WHERE id=?3",
                    params![new_status, now_unix_ms(), dispatch_id],
                )
                .map_err(|e| format!("update dispatch release state failed: {e}"))?;
            if updated == 0 {
                return Err(format!("dispatch_not_found: '{dispatch_id}'"));
            }
            if new_status == "abandoned" {
                let _ = conn.execute(
                    "UPDATE tasks SET status='canceled'
                     WHERE id=(SELECT task_id FROM dispatches WHERE id=?1) AND status='running'",
                    [dispatch_id],
                );
            }
        }
        self.get_dispatch(dispatch_id)?
            .ok_or_else(|| format!("dispatch_not_found: '{dispatch_id}'"))
    }
}

fn row_to_task_summary(r: &rusqlite::Row<'_>) -> rusqlite::Result<TaskSummary> {
    let ad: i64 = r.get(10)?;
    Ok(TaskSummary {
        id: r.get(0)?,
        run_id: r.get(1)?,
        title: r.get(2)?,
        spec: r.get(3)?,
        target_host: r.get(4)?,
        repo_path: r.get(5)?,
        agent: r.get(6)?,
        worktree_mode: r.get(7)?,
        status: r.get(8)?,
        depth: r.get(9)?,
        auto_dispatch: ad != 0,
        result_summary: r.get(11)?,
        item_id: r.get(12)?,
        deps: Vec::new(),
    })
}

fn row_to_dispatch_summary(r: &rusqlite::Row<'_>) -> rusqlite::Result<DispatchSummary> {
    let pane_i: Option<i64> = r.get(11)?;
    Ok(DispatchSummary {
        id: r.get(0)?,
        run_id: r.get(1)?,
        task_id: r.get(2)?,
        task_title: r.get(3)?,
        creator_dispatch_id: r.get(4)?,
        target_host: r.get(5)?,
        ownership: r.get(6)?,
        remote_dispatch_id: r.get(7)?,
        agent: r.get(8)?,
        model: r.get(18)?,
        effort: r.get(19)?,
        execution_mode: r.get(9)?,
        tern_session_name: r.get(10)?,
        tern_pane_id: pane_i.and_then(|v| u64::try_from(v).ok()),
        worktree_path: r.get(12)?,
        git_branch: r.get(13)?,
        status: r.get(14)?,
        progress_note: r.get(15)?,
        started_at: r.get(16)?,
        settled_at: r.get(17)?,
    })
}
