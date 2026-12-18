use std::fs;
use std::path::PathBuf;
use std::sync::RwLock;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tern_bot_proto::{
    AskOption, BotAgent, BotChatSummary, BotRef, BotRole, BotSummary, CreateBotInput,
    DispatchSummary, NeedsYouAsk, RpcRequest, RpcResponse, UiCommandOp, WorkItemLink,
    WorkItemStatus, WorkItemSummary, is_valid_slug, slugify,
};

use crate::adapters::{build_launch_spec, build_worker_launch_spec};
use crate::db::Db;
use crate::db::automations::{NewAutomationInput, UpdateAutomationInput};
use crate::db::bots::{BotRecord, pick_avatar_color};
use crate::db::items::{NewItemInput, ReassignTarget, UpdateItemInput};
use crate::db::mail::NewMailInput;
use crate::db::orch::{NewDispatchInput, NewTaskInput};
use crate::home::{
    allocate_bot_home, find_template, first_soul_purpose, list_skills, memory_add, memory_forget,
    memory_undo, read_home_files, sync_skill_links, write_home_file,
};
use crate::paths::{Paths, atomic_write_text, local_host_name, now_unix_ms};
use crate::preamble::{SHELL_QUOTING, materialize_preamble};
use crate::scheduler::compute_initial_next_run;
use crate::{cron, worktree};

pub struct LocalEngine {
    pub paths: Paths,
    pub db: Db,
    host_name: RwLock<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BotHomeFilesPayload {
    pub bot_ref: String,
    pub home_dir: String,
    pub soul: String,
    pub memory: String,
    pub skills: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OpenChatPrepared {
    pub chat: BotChatSummary,
    pub op: UiCommandOp,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkerStartPrepared {
    pub dispatch: DispatchSummary,
    pub op: UiCommandOp,
    pub prompt_file: String,
    pub initial_prompt: String,
    pub reuse_pane_id: Option<u64>,
}

impl LocalEngine {
    pub fn open(paths: Paths) -> Result<Self, String> {
        paths
            .ensure_base_dirs()
            .map_err(|e| format!("ensure dirs failed: {e}"))?;
        let db = Db::open(&paths.db_path())?;
        Ok(Self {
            paths,
            db,
            host_name: RwLock::new(local_host_name()),
        })
    }

    pub fn open_in_memory(paths: Paths) -> Result<Self, String> {
        paths
            .ensure_base_dirs()
            .map_err(|e| format!("ensure dirs failed: {e}"))?;
        let db = Db::open_in_memory()?;
        Ok(Self {
            paths,
            db,
            host_name: RwLock::new(local_host_name()),
        })
    }

    pub fn local_host_name(&self) -> String {
        self.host_name.read().unwrap().clone()
    }

    fn normalize_local_bot_addr(&self, addr: &str) -> String {
        let trimmed = addr.trim();
        if let Some(slug) = trimmed.strip_prefix("bot:local/") {
            return format!("bot:{}/{}", self.local_host_name(), slug);
        }
        trimmed.to_string()
    }

    pub fn set_local_host_name(&self, name: &str) {
        let trimmed = name.trim();
        if !trimmed.is_empty() && trimmed != "local" {
            *self.host_name.write().unwrap() = trimmed.to_string();
        }
    }

    pub fn list_bots(&self) -> Result<Vec<BotSummary>, String> {
        let mut bots = self.db.list_bots_summary()?;
        let cur_host = self.local_host_name();
        for b in &mut bots {
            if b.host_name == "local" && cur_host != "local" {
                b.host_name = cur_host.clone();
            }
        }
        Ok(bots)
    }

    pub fn create_bot(&self, input: CreateBotInput) -> Result<BotSummary, String> {
        let display_name = input.name.trim();
        if display_name.is_empty() {
            return Err("missing_name: bot name cannot be empty".into());
        }
        let base_slug = match &input.slug {
            Some(s) if !s.trim().is_empty() => {
                let s = s.trim().to_string();
                if !is_valid_slug(&s) {
                    return Err(format!("invalid_slug: '{s}'"));
                }
                s
            }
            _ => slugify(display_name),
        };
        let slug = self.pick_free_slug(&base_slug)?;
        let tpl = find_template(input.template.as_deref());
        let role = input.role.unwrap_or(tpl.role);
        let agent = input
            .agent
            .as_deref()
            .map(BotAgent::from_str_lossy)
            .unwrap_or_default()
            .as_str()
            .to_string();
        let purpose = if input.purpose.trim().is_empty() {
            tpl.default_purpose.to_string()
        } else {
            input.purpose.trim().to_string()
        };
        let host_name = if input.host.trim().is_empty() || input.host.trim() == "local" {
            self.local_host_name()
        } else {
            input.host.trim().to_string()
        };
        let now = now_unix_ms();
        let rec = BotRecord {
            id: format!("bot_{}", uuid::Uuid::new_v4().simple()),
            slug: slug.clone(),
            name: display_name.to_string(),
            host_name,
            agent,
            model: input.model.clone().filter(|s| !s.trim().is_empty()),
            effort: input.effort.clone().filter(|s| !s.trim().is_empty()),
            role,
            purpose,
            paused: false,
            default_cwd: input.default_cwd.clone().filter(|s| !s.trim().is_empty()),
            avatar_color: pick_avatar_color(&slug).to_string(),
            home_chat_id: None,
            created_at: now,
            updated_at: now,
        };

        let home_dir = allocate_bot_home(
            &self.paths.bots_root(),
            &rec,
            input.template.as_deref(),
        )?;
        if let Err(err) = self.db.insert_bot(&rec) {
            let _ = std::fs::remove_dir_all(&home_dir);
            return Err(err);
        }
        let _ = self.db.ensure_home_chat(&rec)?;
        let _ = materialize_preamble(&home_dir, &rec);

        self.show_bot(&slug)?
            .ok_or_else(|| "bot_missing_after_create".into())
    }

    fn pick_free_slug(&self, base: &str) -> Result<String, String> {
        let bots_root = self.paths.bots_root();
        let mut candidate = base.to_string();
        let mut n = 2usize;
        while self.db.get_bot_by_slug(&candidate)?.is_some() || bots_root.join(&candidate).exists() {
            candidate = format!("{base}-{n}");
            n += 1;
        }
        Ok(candidate)
    }

    pub fn show_bot(&self, slug: &str) -> Result<Option<BotSummary>, String> {
        let all = self.list_bots()?;
        Ok(all.into_iter().find(|b| b.slug == slug))
    }

    pub fn read_home(&self, slug: &str) -> Result<BotHomeFilesPayload, String> {
        let rec = self
            .db
            .get_bot_by_slug(slug)?
            .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
        let home_dir = self.paths.bot_home(&rec.slug);
        let (soul, memory) = read_home_files(&home_dir);
        let skills = list_skills(&home_dir);
        Ok(BotHomeFilesPayload {
            bot_ref: format!("{}/{}", self.resolved_host(&rec), rec.slug),
            home_dir: home_dir.to_string_lossy().to_string(),
            soul,
            memory,
            skills,
        })
    }

    pub fn write_home(&self, slug: &str, file: &str, content: &str) -> Result<BotHomeFilesPayload, String> {
        let rec = self
            .db
            .get_bot_by_slug(slug)?
            .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
        let home_dir = self.paths.bot_home(&rec.slug);
        let is_memory = matches!(
            file.trim().to_ascii_uppercase().as_str(),
            "MEMORY" | "MEMORY.MD"
        );
        let before_memory = if is_memory {
            fs::read_to_string(home_dir.join("MEMORY.md")).ok()
        } else {
            None
        };
        write_home_file(&home_dir, file, content)?;
        if let Some(before) = before_memory
            && before != content
        {
            self.db.record_memory_change(
                &rec.id,
                "edit",
                &before,
                content,
                "Edited by owner",
            )?;
        }
        if file.to_ascii_uppercase().contains("SOUL") {
            let p = first_soul_purpose(content);
            if !p.is_empty() {
                let _ = self
                    .db
                    .update_bot_fields(&rec.slug, None, None, None, Some(&p), None);
            }
        }
        let updated = self
            .db
            .get_bot_by_slug(slug)?
            .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
        let _ = materialize_preamble(&home_dir, &updated);
        self.read_home(slug)
    }

    pub fn prepare_open_chat(
        &self,
        slug: &str,
        chat_id: Option<&str>,
        new_chat: bool,
        title: Option<&str>,
        initial_prompt: Option<String>,
        focus: bool,
    ) -> Result<OpenChatPrepared, String> {
        let rec = self
            .db
            .get_bot_by_slug(slug)?
            .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
        let chat = if new_chat {
            let t = title
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("New Task Chat");
            self.db.create_chat(
                &rec.id,
                "task",
                t,
                &rec.agent,
                Some(format!("bot:{}", rec.slug)),
            )?
        } else if let Some(cid) = chat_id {
            self.db
                .get_chat(cid)?
                .ok_or_else(|| format!("chat_not_found: '{cid}'"))?
        } else {
            self.db.ensure_home_chat(&rec)?
        };

        let home_dir = self.paths.bot_home(&rec.slug);
        let preamble_path = materialize_preamble(&home_dir, &rec)?;
        if chat.tern_pane_id.is_none() {
            // A new pane reads SOUL.md and MEMORY.md from the preamble just written.
            crate::home::record_home_given(&home_dir, &chat.id);
        }
        let launch = build_launch_spec(
            &rec,
            &chat,
            &home_dir,
            &preamble_path,
            &self.paths.root,
            initial_prompt,
        );
        let session_name = chat
            .tern_session_name
            .clone()
            .unwrap_or_else(|| format!("bot:{}", rec.slug));
        let host = self.resolved_host(&rec);

        Ok(OpenChatPrepared {
            op: UiCommandOp::OpenBotChat {
                host,
                bot_slug: rec.slug.clone(),
                chat_id: chat.id.clone(),
                session_name,
                cwd: launch.cwd,
                program: launch.program,
                args: launch.args,
                env: launch.env,
                use_tern_native_agent: launch.use_tern_native_agent,
                initial_prompt: launch.initial_prompt,
                existing_pane_id: chat.tern_pane_id,
                focus,
            },
            chat,
        })
    }

    pub fn delete_bot(&self, slug: &str, delete_folder: bool) -> Result<bool, String> {
        let deleted = self.db.delete_bot(slug)?;
        if deleted.is_some() && delete_folder {
            let home_dir = self.paths.bot_home(slug);
            if home_dir.exists() {
                let _ = std::fs::remove_dir_all(&home_dir);
            }
        }
        Ok(deleted.is_some())
    }

    fn resolved_host(&self, rec: &BotRecord) -> String {
        if rec.host_name == "local" {
            self.local_host_name()
        } else {
            rec.host_name.clone()
        }
    }

    pub fn write_worker_prompt_file(
        &self,
        bot_slug: &str,
        dispatch_id: &str,
        run_id: &str,
        task_id: &str,
        spec: &str,
        cwd: &str,
        reply_to_addr: &str,
    ) -> Result<(PathBuf, String), String> {
        let prompts_dir = self.paths.bot_home(bot_slug).join("runtime").join("prompts");
        fs::create_dir_all(&prompts_dir)
            .map_err(|e| format!("create prompts dir failed: {e}"))?;
        let prompt_path = prompts_dir.join(format!("{dispatch_id}.md"));
        let body = format!(
            "# Worker Dispatch `{dispatch_id}`\n\n\
             - Run ID: `{run_id}`\n\
             - Task ID: `{task_id}`\n\
             - Dispatch ID: `{dispatch_id}`\n\
             - Working Directory: `{cwd}`\n\
             - Report To: `{reply_to_addr}`\n\n\
             ## Task Specification\n\n{spec}\n\n\
             ## Required Lifecycle Commands\n\n\
             - Ask a blocking question when unclear:\n\
               `tern-bot mail ask --dispatch-id {dispatch_id} --question '...' --options 'a,b' --timeout-ms 600000 --json`\n\
             - Send heartbeat/progress:\n\
               `tern-bot mail send --from dispatch:{dispatch_id} --to {reply_to_addr} --msg-type heartbeat --body 'Progress...' --json`\n\
             - Check your mailbox:\n\
               `tern-bot mail check --to dispatch:{dispatch_id} --json`\n\
             - Report completion ONCE before ending:\n\
               `tern-bot mail done --dispatch-id {dispatch_id} --outcome succeeded --subject 'Done' --body 'Summary of changes and tests' --json`\n\
             - If your work is waiting on CI or a review, report completion now and say what is still pending; never end your turn silently waiting.\n\
             - Put text you pass as a flag value in single quotes: in double quotes the shell first runs any $(command) or `command` in it. In single quotes, {SHELL_QUOTING}.\n"
        );
        atomic_write_text(&prompt_path, &body, false)
            .map_err(|e| format!("write worker prompt failed: {e}"))?;
        let initial_prompt = format!(
            "Read `{}` and execute the task `{task_id}` for run `{run_id}`. Report completion once with `tern-bot mail done --dispatch-id {dispatch_id} --outcome succeeded|failed --body '...'`.",
            prompt_path.display()
        );
        Ok((prompt_path, initial_prompt))
    }

    pub fn prepare_worker_start_local(
        &self,
        params: &Value,
    ) -> Result<WorkerStartPrepared, String> {
        let run_id = req_str(params, "run_id")?;
        let run = self
            .db
            .get_run_detail(run_id)?
            .ok_or_else(|| format!("run_not_found: '{run_id}'"))?;
        let bot = self
            .db
            .list_bot_records()?
            .into_iter()
            .find(|b| b.id == run.bot_id)
            .ok_or_else(|| format!("bot_not_found: '{}'", run.bot_id))?;

        let creator_dispatch_id = params
            .get("creator_dispatch_id")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(ToString::to_string);
        let depth = if let Some(cid) = &creator_dispatch_id
            && let Some(parent) = self.db.get_dispatch(cid)?
            && let Some(pt) = self.db.get_task(&parent.task_id)?
        {
            pt.depth + 1
        } else {
            params.get("depth").and_then(Value::as_i64).unwrap_or(0)
        };

        let reuse_dispatch_id = params
            .get("reuse_dispatch")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        let reuse_prev = if let Some(rd) = reuse_dispatch_id {
            Some(
                self.db
                    .get_dispatch(rd)?
                    .ok_or_else(|| format!("dispatch_not_found: '{rd}'"))?,
            )
        } else {
            None
        };

        let explicit_task_id = params
            .get("task_id")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        let task = if let Some(tid) = explicit_task_id {
            self.db
                .get_task(tid)?
                .ok_or_else(|| format!("task_not_found: '{tid}'"))?
        } else {
            let spec = params
                .get("spec")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| "invalid_params: missing 'task_id' or 'spec'".to_string())?;
            let title = params
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let target_host = params
                .get("host")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&bot.host_name)
                .to_string();
            let worktree_mode = params
                .get("worktree")
                .and_then(Value::as_str)
                .unwrap_or("keep")
                .to_string();
            self.db.create_task(NewTaskInput {
                run_id: run.id.clone(),
                title,
                spec: spec.to_string(),
                target_host,
                repo_path: params
                    .get("repo_path")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
                    .or_else(|| Some(run.cwd.clone())),
                agent: params
                    .get("agent")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                worktree_mode,
                deps: params
                    .get("deps")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default(),
                depth,
                auto_dispatch: false,
                item_id: params.get("item_id").and_then(Value::as_i64),
            })?
        };

        let dispatch_id = format!(
            "dsp_{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        );
        let execution_mode = params
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("tern_pane")
            .to_string();
        let agent = params
            .get("agent")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .or(task.agent.as_deref())
            .unwrap_or(&bot.agent)
            .to_string();
        let model = params.get("model").and_then(Value::as_str);

        let mut created_worktree: Option<(String, PathBuf, String)> = None;
        let (work_dir, worktree_path, git_branch) = if let Some(prev) = &reuse_prev {
            if model.is_some() {
                return Err("cannot_override_model_on_reused_terminal: omit --model when reusing dispatch".into());
            }
            let dir = prev
                .worktree_path
                .clone()
                .unwrap_or_else(|| run.cwd.clone());
            (
                PathBuf::from(&dir),
                prev.worktree_path.clone(),
                prev.git_branch.clone(),
            )
        } else {
            let wt_mode = params
                .get("worktree")
                .and_then(Value::as_str)
                .unwrap_or(&task.worktree_mode);
            let base_repo = task
                .repo_path
                .as_deref()
                .unwrap_or(&run.cwd);
            if wt_mode == "new" {
                let (wt_path, branch) =
                    worktree::create_worktree(&PathBuf::from(base_repo), &dispatch_id)?;
                let wt_str = wt_path.to_string_lossy().to_string();
                created_worktree = Some((base_repo.to_string(), wt_path.clone(), branch.clone()));
                (wt_path, Some(wt_str), Some(branch))
            } else {
                (PathBuf::from(base_repo), None, None)
            }
        };

        let reply_to = if let Some(cid) = &creator_dispatch_id {
            format!("dispatch:{cid}")
        } else {
            format!("bot:{}/{}", self.resolved_host(&bot), bot.slug)
        };
        let work_dir_str = work_dir.to_string_lossy().to_string();
        let (prompt_path, initial_prompt) = match self.write_worker_prompt_file(
            &bot.slug,
            &dispatch_id,
            &run.id,
            &task.id,
            &task.spec,
            &work_dir_str,
            &reply_to,
        ) {
            Ok(value) => value,
            Err(err) => {
                if let Some((repo, wt, branch)) = &created_worktree {
                    let _ = worktree::remove_worktree(
                        &PathBuf::from(repo.as_str()),
                        wt,
                        Some(branch.as_str()),
                        true,
                        true,
                    );
                }
                return Err(err);
            }
        };
        let launch = build_worker_launch_spec(
            &agent,
            model,
            &work_dir,
            &prompt_path,
            &self.paths.root,
            &run.id,
            &task.id,
            &dispatch_id,
            &execution_mode,
            Some(initial_prompt.clone()),
        );
        let sess_name = format!("orch:{}", run.id);
        let reuse_pane_id = reuse_prev
            .as_ref()
            .and_then(|p| p.tern_pane_id)
            .or_else(|| params.get("terminal").and_then(Value::as_u64));
        let dispatch = match self.db.create_dispatch(NewDispatchInput {
            id: dispatch_id.clone(),
            run_id: run.id.clone(),
            task_id: task.id.clone(),
            creator_dispatch_id,
            target_host: self.resolved_host(&bot),
            ownership: "local".into(),
            remote_dispatch_id: None,
            agent: agent.clone(),
            execution_mode: execution_mode.clone(),
            tern_session_name: Some(sess_name.clone()),
            tern_pane_id: reuse_pane_id,
            worktree_path,
            git_branch,
            prompt_file: Some(prompt_path.to_string_lossy().to_string()),
        }) {
            Ok(dispatch) => dispatch,
            Err(err) => {
                if let Some((repo, wt, branch)) = &created_worktree {
                    let _ = worktree::remove_worktree(
                        &PathBuf::from(repo.as_str()),
                        wt,
                        Some(branch.as_str()),
                        true,
                        true,
                    );
                }
                return Err(err);
            }
        };
        let focus = params.get("focus").and_then(Value::as_bool).unwrap_or(false);
        let op = UiCommandOp::SpawnWorkerPane {
            host: self.resolved_host(&bot),
            session_name: sess_name,
            cwd: launch.cwd,
            program: launch.program,
            args: launch.args,
            env: launch.env,
            use_tern_native_agent: launch.use_tern_native_agent,
            initial_prompt: launch.initial_prompt,
            focus,
        };
        Ok(WorkerStartPrepared {
            dispatch,
            op,
            prompt_file: prompt_path.to_string_lossy().to_string(),
            initial_prompt,
            reuse_pane_id,
        })
    }

    pub fn handle_rpc(&self, req: RpcRequest) -> RpcResponse {
        let id = req.id.clone();
        match self.dispatch_rpc(&req.method, req.params) {
            Ok(v) => RpcResponse::ok(id, v),
            Err(err) => {
                let (code, msg) = split_err(&err);
                RpcResponse::err(id, code, msg)
            }
        }
    }

    fn dispatch_rpc(&self, method: &str, params: Value) -> Result<Value, String> {
        match method {
            "ping" => Ok(json!({
                "ok": true,
                "host": self.local_host_name(),
                "version": crate::version::PKG_VERSION,
                "build_id": crate::version::BUILD_ID,
                "os": crate::version::TARGET_OS,
                "arch": crate::version::TARGET_ARCH,
            })),
            "bots.list" => Ok(json!({ "bots": self.list_bots()? })),
            "bots.create" => {
                let input: CreateBotInput = serde_json::from_value(params)
                    .map_err(|e| format!("invalid_params: {e}"))?;
                let bot = self.create_bot(input)?;
                Ok(json!({ "bot": bot }))
            }
            "bots.show" => {
                let slug = req_str(&params, "slug")?;
                let bot = self
                    .show_bot(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                Ok(json!({ "bot": bot }))
            }
            "bots.update" => {
                let slug = req_str(&params, "slug")?;
                let agent = params.get("agent").and_then(Value::as_str);
                let model = params.get("model").map(|v| v.as_str());
                let effort = params.get("effort").map(|v| v.as_str());
                let purpose = params.get("purpose").and_then(Value::as_str);
                let role = params
                    .get("role")
                    .and_then(Value::as_str)
                    .map(BotRole::from_str_lossy);
                let rec = self
                    .db
                    .update_bot_fields(slug, agent, model, effort, purpose, role)?;
                let _ = materialize_preamble(&self.paths.bot_home(&rec.slug), &rec);
                Ok(json!({ "bot": self.show_bot(slug)? }))
            }
            "bots.set_paused" => {
                let slug = req_str(&params, "slug")?;
                let paused = params
                    .get("paused")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                self.db.set_bot_paused(slug, paused)?;
                Ok(json!({ "bot": self.show_bot(slug)? }))
            }
            "bots.delete" => {
                let slug = req_str(&params, "slug")?;
                let delete_folder = params
                    .get("delete_folder")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let deleted = self.delete_bot(slug, delete_folder)?;
                Ok(json!({ "deleted": deleted }))
            }
            "bots.read_home" => {
                let slug = req_str(&params, "slug")?;
                let payload = self.read_home(slug)?;
                Ok(serde_json::to_value(payload).unwrap_or_default())
            }
            "bots.write_home" => {
                let slug = req_str(&params, "slug")?;
                let file = req_str(&params, "file")?;
                let content = req_str(&params, "content")?;
                let payload = self.write_home(slug, file, content)?;
                Ok(serde_json::to_value(payload).unwrap_or_default())
            }
            "bots.list_chats" => {
                let slug = req_str(&params, "slug")?;
                let include_closed = params
                    .get("all")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let chats = self.db.list_chats(&rec.id, include_closed)?;
                Ok(json!({ "chats": chats }))
            }
            "bots.prepare_open_chat" => {
                let slug = req_str(&params, "slug")?;
                let chat_id = params.get("chat_id").and_then(Value::as_str);
                let new_chat = params
                    .get("new_chat")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let title = params.get("title").and_then(Value::as_str);
                let initial_prompt = params
                    .get("initial_prompt")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                let focus = params.get("focus").and_then(Value::as_bool).unwrap_or(true);
                let prepared =
                    self.prepare_open_chat(slug, chat_id, new_chat, title, initial_prompt, focus)?;
                Ok(serde_json::to_value(prepared).unwrap_or_default())
            }
            "bots.bind_chat_pane" => {
                let chat_id = req_str(&params, "chat_id")?;
                let pane_id = params.get("pane_id").and_then(Value::as_u64);
                let session_name = params.get("session_name").and_then(Value::as_str);
                self.db
                    .update_chat_pane(chat_id, session_name, pane_id, Some("open"))?;
                Ok(json!({ "ok": true }))
            }
            "memory.list" => {
                let slug = req_str(&params, "slug")?;
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let (_, memory) = read_home_files(&self.paths.bot_home(&rec.slug));
                Ok(json!({ "memory": memory }))
            }
            "memory.add" => {
                let slug = req_str(&params, "slug")?;
                let fact = req_str(&params, "fact")?;
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let line = memory_add(&self.db, &self.paths.bot_home(&rec.slug), &rec, fact)?;
                let _ = materialize_preamble(&self.paths.bot_home(&rec.slug), &rec);
                Ok(json!({ "added": line }))
            }
            "memory.forget" => {
                let slug = req_str(&params, "slug")?;
                let fact = req_str(&params, "fact")?;
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let removed =
                    memory_forget(&self.db, &self.paths.bot_home(&rec.slug), &rec, fact)?;
                let _ = materialize_preamble(&self.paths.bot_home(&rec.slug), &rec);
                Ok(json!({ "removed": removed }))
            }
            "memory.history" => {
                let slug = req_str(&params, "slug")?;
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let rows = self.db.list_memory_history(&rec.id, 20)?;
                let out: Vec<Value> = rows
                    .into_iter()
                    .map(|r| {
                        json!({
                            "id": r.id,
                            "kind": r.kind,
                            "summary": r.summary,
                            "created_at": r.created_at,
                        })
                    })
                    .collect();
                Ok(json!({ "history": out }))
            }
            "memory.undo" => {
                let slug = req_str(&params, "slug")?;
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let restored = memory_undo(&self.db, &self.paths.bot_home(&rec.slug), &rec)?;
                let _ = materialize_preamble(&self.paths.bot_home(&rec.slug), &rec);
                Ok(json!({ "restored": restored }))
            }
            "skills.list" => {
                let slug = req_str(&params, "slug")?;
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let skills = list_skills(&self.paths.bot_home(&rec.slug));
                Ok(json!({ "skills": skills }))
            }
            "skills.sync" => {
                let slug = req_str(&params, "slug")?;
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let warnings = sync_skill_links(&self.paths.bot_home(&rec.slug));
                Ok(json!({ "ok": true, "warnings": warnings }))
            }
            "items.list" => {
                let slug = params.get("slug").and_then(Value::as_str);
                let all = params.get("all").and_then(Value::as_bool).unwrap_or(false);
                let mut items = self.db.list_items(slug, all)?;
                let cur = self.local_host_name();
                for it in &mut items {
                    if it.host_name == "local" && cur != "local" {
                        it.host_name = cur.clone();
                        if let Some((_, s)) = it.bot_ref.split_once('/') {
                            it.bot_ref = format!("{cur}/{s}");
                        }
                    }
                }
                Ok(json!({ "items": items }))
            }
            "items.add" => {
                let slug = req_str(&params, "slug")?;
                let title = req_str(&params, "title")?;
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let status = params
                    .get("status")
                    .and_then(Value::as_str)
                    .and_then(WorkItemStatus::from_str_lossy)
                    .unwrap_or(WorkItemStatus::Planned);
                let links: Vec<WorkItemLink> = params
                    .get("links")
                    .cloned()
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default();
                let item = self.db.add_item(NewItemInput {
                    bot_id: rec.id,
                    origin_chat_id: rec.home_chat_id,
                    title: title.to_string(),
                    description: params
                        .get("description")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    done_means: params
                        .get("done_means")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    status,
                    links,
                })?;
                Ok(json!({ "item": item }))
            }
            "items.show" => {
                let item_id = params
                    .get("id")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| "invalid_params: missing numeric id".to_string())?;
                let detail = self
                    .db
                    .get_item_detail(item_id)?
                    .ok_or_else(|| format!("item_not_found: {item_id}"))?;
                Ok(json!({ "item": detail.item, "comments": detail.comments }))
            }
            "items.set" => {
                let item_id = params
                    .get("id")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| "invalid_params: missing numeric id".to_string())?;
                let expected_version = params.get("expected_version").and_then(Value::as_i64);
                let status = match params.get("status").and_then(Value::as_str) {
                    Some(s) => Some(
                        WorkItemStatus::from_str_lossy(s)
                            .ok_or_else(|| format!("invalid_status: '{s}'"))?,
                    ),
                    None => None,
                };
                let ask = match params.get("ask").and_then(Value::as_str) {
                    Some(q) if !q.trim().is_empty() => {
                        let options: Vec<AskOption> = params
                            .get("options")
                            .cloned()
                            .and_then(|v| serde_json::from_value(v).ok())
                            .unwrap_or_default();
                        let recommended = params
                            .get("recommended")
                            .and_then(Value::as_u64)
                            .map(|v| v as usize);
                        let multi = params
                            .get("multi")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let context = params
                            .get("comment")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        Some(NeedsYouAsk {
                            comment_id: String::new(),
                            context,
                            question: q.trim().to_string(),
                            options,
                            recommended,
                            multi,
                        })
                    }
                    _ => None,
                };
                let item = self.db.update_item(UpdateItemInput {
                    item_id,
                    expected_version,
                    title: params
                        .get("title")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    description: params
                        .get("description")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    done_means: params
                        .get("done_means")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    status,
                    wait_note: params
                        .get("note")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    comment_body: params
                        .get("comment")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    ask,
                    force: params.get("force").and_then(Value::as_bool).unwrap_or(false),
                    reason: params
                        .get("reason")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                })?;
                Ok(json!({ "item": item }))
            }
            "items.answer" => {
                let item_id = params
                    .get("id")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| "invalid_params: missing numeric id".to_string())?;
                let text = req_str(&params, "text")?;
                let comment_id = params.get("comment_id").and_then(Value::as_str);
                let actor = params
                    .get("actor")
                    .and_then(Value::as_str)
                    .unwrap_or("owner");
                let item: WorkItemSummary =
                    self.db.answer_item(item_id, comment_id, text, actor)?;
                // Sync allowlist member approval if linked to an external member request.
                let lower = text.trim().to_ascii_lowercase();
                for link in &item.links {
                    if link.kind == "member" {
                        if lower.contains("cho phép") || lower == "allow" || lower == "yes" {
                            let _ = self.db.set_member_allowed(&link.ref_value, true);
                        } else if lower.contains("từ chối") || lower == "deny" || lower == "no" {
                            let _ = self.db.set_member_allowed(&link.ref_value, false);
                        }
                    }
                }
                Ok(json!({ "item": item }))
            }
            "items.comment" => {
                let item_id = params
                    .get("id")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| "invalid_params: missing numeric id".to_string())?;
                let text = req_str(&params, "text")?;
                let item = self.db.update_item(UpdateItemInput {
                    item_id,
                    expected_version: None,
                    title: None,
                    description: None,
                    done_means: None,
                    status: None,
                    wait_note: None,
                    comment_body: Some(text.to_string()),
                    ask: None,
                    force: false,
                    reason: None,
                })?;
                Ok(json!({ "item": item }))
            }
            "items.reassign" => {
                let item_id = params
                    .get("id")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| "invalid_params: missing numeric id".to_string())?;
                let to = req_str(&params, "to")?.trim();
                let lower = to.to_ascii_lowercase();
                if ["dispatch:", "term_", "ctx_"].iter().any(|p| lower.starts_with(p)) {
                    return Err("invalid_argument: Items can only be reassigned to a bot (bot:<host>/<slug>) or to owner, never an ephemeral worker. Keep workers as dispatch: links.".into());
                }
                let cur = self
                    .db
                    .get_item_detail(item_id)?
                    .ok_or_else(|| format!("item_not_found: {item_id}"))?
                    .item;
                let target_rec = if lower == "owner" {
                    None
                } else {
                    let br = BotRef::parse(to.strip_prefix("bot:").unwrap_or(to))?;
                    let here = self.local_host_name();
                    if br.host != "local" && br.host != here {
                        return Err(format!(
                            "invalid_argument: items can only be reassigned to a bot on this host ({here}), not '{}'",
                            br.host
                        ));
                    }
                    let rec = self
                        .db
                        .get_bot_by_slug(&br.slug)?
                        .ok_or_else(|| format!("bot_not_found: '{}'", br.slug))?;
                    let owns_it = cur.bot_ref.rsplit('/').next() == Some(rec.slug.as_str());
                    if rec.paused && !owns_it {
                        return Err(format!(
                            "invalid_argument: {} is paused, so reassigning to it cannot wake it until its owner unpauses it.",
                            rec.name
                        ));
                    }
                    Some(rec)
                };
                let target = match &target_rec {
                    None => ReassignTarget::Owner,
                    Some(rec) => ReassignTarget::Bot {
                        id: &rec.id,
                        name: &rec.name,
                    },
                };
                let note = params.get("note").and_then(Value::as_str);
                let actor = match params.get("actor").and_then(Value::as_str) {
                    Some("owner") => "owner",
                    _ => "bot",
                };
                let out = self.db.reassign_item(
                    item_id,
                    target,
                    note,
                    params.get("expected_version").and_then(Value::as_i64),
                    actor,
                )?;
                if out.changed
                    && let Some(rec) = &target_rec
                {
                    let said = note
                        .map(str::trim)
                        .filter(|n| !n.is_empty())
                        .map(|n| format!(": \"{n}\""))
                        .unwrap_or_default();
                    self.db.send_mail(NewMailInput {
                        from_addr: format!("item:{item_id}"),
                        to_addr: format!("bot:{}/{}", rec.host_name, rec.slug),
                        to_chat_id: rec.home_chat_id.clone(),
                        run_id: None,
                        dispatch_id: None,
                        item_id: Some(item_id),
                        msg_type: "item".into(),
                        subject: format!("Item #{item_id} reassigned to you"),
                        body: format!(
                            "{} reassigned item #{item_id} \"{}\" to you{said}. This item is now assigned to you (status: {}). Read its full context, links and activity with `{} item show {item_id}`, then pick it up from there.",
                            out.from_bot_name,
                            out.item.title,
                            out.item.status.label(),
                            crate::preamble::CLI_BIN
                        ),
                        payload_json: None,
                        reply_to_id: None,
                    })?;
                }
                Ok(json!({ "item": out.item, "unchanged": !out.changed }))
            }
            "runs.create" => {
                let slug = req_str(&params, "slug")?;
                let objective = req_str(&params, "objective")?;
                let cwd = params
                    .get("cwd")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(".");
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let run = self.db.create_run(
                    &rec.id,
                    rec.home_chat_id.as_deref(),
                    objective,
                    cwd,
                )?;
                Ok(json!({ "run": run }))
            }
            "runs.list" => {
                let slug = params.get("slug").and_then(Value::as_str);
                let status = params.get("status").and_then(Value::as_str);
                let runs = self.db.list_runs(slug, status)?;
                Ok(json!({ "runs": runs }))
            }
            "runs.show" => {
                let id = req_str(&params, "id")?;
                let run = self
                    .db
                    .get_run_detail(id)?
                    .ok_or_else(|| format!("run_not_found: '{id}'"))?;
                Ok(json!({ "run": run }))
            }
            "runs.complete" => {
                let id = req_str(&params, "id")?;
                let status = params
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("completed");
                let force = params.get("force").and_then(Value::as_bool).unwrap_or(false);
                let run = self.db.complete_run(id, status, force)?;
                Ok(json!({ "run": run }))
            }
            "tasks.create" => {
                let run_id = req_str(&params, "run_id")?;
                let spec = req_str(&params, "spec")?;
                let title = params
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let run = self
                    .db
                    .get_run_detail(run_id)?
                    .ok_or_else(|| format!("run_not_found: '{run_id}'"))?;
                let target_host = params
                    .get("target_host")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&self.local_host_name())
                    .to_string();
                let deps: Vec<String> = params
                    .get("deps")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let depth = if let Some(cid) = params.get("creator_dispatch_id").and_then(Value::as_str)
                    && let Some(parent) = self.db.get_dispatch(cid)?
                    && let Some(pt) = self.db.get_task(&parent.task_id)?
                {
                    pt.depth + 1
                } else {
                    params.get("depth").and_then(Value::as_i64).unwrap_or(0)
                };
                let task = self.db.create_task(NewTaskInput {
                    run_id: run.id,
                    title,
                    spec: spec.to_string(),
                    target_host,
                    repo_path: params
                        .get("repo_path")
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                        .or(Some(run.cwd)),
                    agent: params
                        .get("agent")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    worktree_mode: params
                        .get("worktree_mode")
                        .and_then(Value::as_str)
                        .unwrap_or("keep")
                        .to_string(),
                    deps,
                    depth,
                    auto_dispatch: params
                        .get("auto_dispatch")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    item_id: params.get("item_id").and_then(Value::as_i64),
                })?;
                Ok(json!({ "task": task }))
            }
            "tasks.add_dep" => {
                let task_id = req_str(&params, "task_id")?;
                let dep_task_id = req_str(&params, "dep_task_id")?;
                let task = self.db.add_task_dependency(task_id, dep_task_id)?;
                Ok(json!({ "task": task }))
            }
            "tasks.list" => {
                let run_id = req_str(&params, "run_id")?;
                let ready_only = params
                    .get("ready_only")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let tasks = self.db.list_tasks(run_id, ready_only)?;
                Ok(json!({ "tasks": tasks }))
            }
            "worktree.create" => {
                let repo_path = req_str(&params, "repo_path")?;
                let dispatch_id = req_str(&params, "dispatch_id")?;
                let (wt_path, branch) =
                    worktree::create_worktree(&PathBuf::from(repo_path), dispatch_id)?;
                Ok(json!({
                    "worktree_path": wt_path.to_string_lossy(),
                    "branch": branch,
                }))
            }
            "worktree.release" => {
                let repo_path = req_str(&params, "repo_path")?;
                let worktree_path = req_str(&params, "worktree_path")?;
                let branch = params.get("branch").and_then(Value::as_str);
                let force = params.get("force").and_then(Value::as_bool).unwrap_or(false);
                let delete_branch = params
                    .get("delete_branch")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let out = worktree::remove_worktree(
                    &PathBuf::from(repo_path),
                    &PathBuf::from(worktree_path),
                    branch,
                    force,
                    delete_branch,
                )?;
                Ok(json!({
                    "removed": out.removed,
                    "preserved_dirty": out.preserved_dirty,
                    "branch_deleted": out.branch_deleted,
                }))
            }
            "workers.write_prompt" => {
                let slug = params
                    .get("bot_slug")
                    .and_then(Value::as_str)
                    .unwrap_or("worker");
                let dispatch_id = req_str(&params, "dispatch_id")?;
                let run_id = req_str(&params, "run_id")?;
                let task_id = req_str(&params, "task_id")?;
                let spec = req_str(&params, "spec")?;
                let cwd = params.get("cwd").and_then(Value::as_str).unwrap_or(".");
                let reply_to = params
                    .get("reply_to")
                    .and_then(Value::as_str)
                    .unwrap_or("bot:local/orch");
                let (p, init) = self.write_worker_prompt_file(
                    slug,
                    dispatch_id,
                    run_id,
                    task_id,
                    spec,
                    cwd,
                    reply_to,
                )?;
                Ok(json!({
                    "prompt_file": p.to_string_lossy(),
                    "initial_prompt": init,
                }))
            }
            "workers.prepare_start" => {
                let prepared = self.prepare_worker_start_local(&params)?;
                Ok(serde_json::to_value(prepared).unwrap_or_default())
            }
            "workers.bind_pane" => {
                let dispatch_id = req_str(&params, "dispatch_id")?;
                let session_name = params.get("session_name").and_then(Value::as_str);
                let pane_id = params.get("pane_id").and_then(Value::as_u64);
                let remote_dispatch_id = params.get("remote_dispatch_id").and_then(Value::as_str);
                let dispatch = self.db.bind_dispatch_pane(
                    dispatch_id,
                    session_name,
                    pane_id,
                    remote_dispatch_id,
                )?;
                Ok(json!({ "dispatch": dispatch }))
            }
            "workers.list" => {
                let run_id = params.get("run_id").and_then(Value::as_str);
                let active_only = params
                    .get("active_only")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let dispatches = self.db.list_dispatches(run_id, active_only)?;
                Ok(json!({ "workers": dispatches }))
            }
            "workers.heartbeat" => {
                let dispatch_id = req_str(&params, "dispatch_id")?;
                let note = params.get("note").and_then(Value::as_str);
                let status = params.get("status").and_then(Value::as_str);
                let dispatch = self.db.update_dispatch_progress(dispatch_id, status, note)?;
                Ok(json!({ "dispatch": dispatch }))
            }
            "workers.settle" => {
                let dispatch_id = req_str(&params, "dispatch_id")?;
                let outcome = req_str(&params, "outcome")?;
                let body = params
                    .get("body")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if outcome == "failed" && body.trim().is_empty() {
                    return Err("missing_body: failed outcome requires --body".into());
                }
                let subject = params
                    .get("subject")
                    .and_then(Value::as_str)
                    .unwrap_or("Worker done")
                    .to_string();
                let res = self.db.settle_dispatch(dispatch_id, outcome, body)?;
                let run = self.db.get_run_detail(&res.dispatch.run_id)?;
                let to_addr = if let Some(cid) = &res.dispatch.creator_dispatch_id {
                    format!("dispatch:{cid}")
                } else if let Some(r) = &run {
                    format!("bot:{}", r.bot_ref)
                } else {
                    "bot:local/orch".to_string()
                };
                let mail = self.db.send_mail(NewMailInput {
                    from_addr: format!("dispatch:{dispatch_id}"),
                    to_addr,
                    to_chat_id: None,
                    run_id: Some(res.dispatch.run_id.clone()),
                    dispatch_id: Some(dispatch_id.to_string()),
                    item_id: res.task.item_id,
                    msg_type: "worker_done".into(),
                    subject,
                    body: body.to_string(),
                    payload_json: params.get("files").map(|f| f.to_string()),
                    reply_to_id: None,
                })?;
                Ok(json!({
                    "dispatch": res.dispatch,
                    "task": res.task,
                    "newly_ready_tasks": res.newly_ready_tasks,
                    "auto_dispatch_tasks": res.auto_dispatch_tasks,
                    "mail": mail,
                }))
            }
            "workers.mark_released" => {
                let dispatch_id = req_str(&params, "dispatch_id")?;
                let status = params
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("released");
                let dispatch = self.db.mark_dispatch_released(dispatch_id, status)?;
                Ok(json!({ "dispatch": dispatch }))
            }
            "mail.send" | "mail.deliver" => {
                let from = self.normalize_local_bot_addr(req_str(&params, "from")?);
                let to = self.normalize_local_bot_addr(req_str(&params, "to")?);
                let body = req_str(&params, "body")?;
                let msg_type = params
                    .get("msg_type")
                    .and_then(Value::as_str)
                    .unwrap_or("note")
                    .to_string();
                let subject = params
                    .get("subject")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let dispatch_id = params
                    .get("dispatch_id")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                let run_id = params
                    .get("run_id")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                let mut item_id = params.get("item_id").and_then(Value::as_i64);

                if msg_type == "question"
                    && params.get("escalate_item").and_then(Value::as_bool).unwrap_or(false)
                    && let Some(bot) = self.db.list_bot_records()?.into_iter().next()
                {
                    let opts: Vec<AskOption> = params
                        .get("options")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(|s| AskOption {
                                    label: s.trim().to_string(),
                                    detail: None,
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let created_item = self.db.add_item(NewItemInput {
                        bot_id: bot.id,
                        origin_chat_id: bot.home_chat_id,
                        title: if subject.is_empty() {
                            format!("Worker Question ({from})")
                        } else {
                            subject.clone()
                        },
                        description: Some(body.to_string()),
                        done_means: None,
                        status: WorkItemStatus::NeedsYou,
                        links: vec![],
                    })?;
                    let updated = self.db.update_item(UpdateItemInput {
                        item_id: created_item.id,
                        expected_version: Some(created_item.version),
                        title: None,
                        description: None,
                        done_means: None,
                        status: Some(WorkItemStatus::NeedsYou),
                        wait_note: None,
                        comment_body: Some(body.to_string()),
                        ask: Some(NeedsYouAsk {
                            comment_id: String::new(),
                            context: format!("From {from}"),
                            question: body.to_string(),
                            options: opts,
                            recommended: Some(1),
                            multi: false,
                        }),
                        force: false,
                        reason: None,
                    })?;
                    item_id = Some(updated.id);
                }

                let mail = self.db.send_mail(NewMailInput {
                    from_addr: from,
                    to_addr: to,
                    to_chat_id: params
                        .get("to_chat_id")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    run_id,
                    dispatch_id,
                    item_id,
                    msg_type,
                    subject,
                    body: body.to_string(),
                    payload_json: params.get("payload").map(|v| v.to_string()),
                    reply_to_id: params
                        .get("reply_to_id")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                })?;
                Ok(json!({ "mail": mail }))
            }
            "mail.check" => {
                let to = self.normalize_local_bot_addr(req_str(&params, "to")?);
                let types: Vec<String> = params
                    .get("types")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let ack = params.get("ack").and_then(Value::as_str);
                let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize;
                let messages = self.db.check_inbox(&to, &types, ack, limit)?;
                Ok(json!({ "messages": messages }))
            }
            "mail.reply" => {
                let id = req_str(&params, "id")?;
                let from = params
                    .get("from")
                    .and_then(Value::as_str)
                    .unwrap_or("coordinator");
                let body = req_str(&params, "body")?;
                let reply = self.db.reply_to_mail(id, from, body)?;
                Ok(json!({ "mail": reply }))
            }
            "mail.find_reply" => {
                let id = req_str(&params, "id")?;
                let reply = self.db.find_reply_for(id)?;
                Ok(json!({ "reply": reply }))
            }
            "auto.create" => {
                let slug = req_str(&params, "slug")?;
                let name = req_str(&params, "name")?;
                let trigger_kind = req_str(&params, "trigger_kind")?;
                let prompt = params
                    .get("prompt")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let trigger_spec = params
                    .get("trigger_spec")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let target_chat_mode = params
                    .get("target_chat_mode")
                    .and_then(Value::as_str)
                    .unwrap_or("home")
                    .to_string();
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let now = now_unix_ms();
                let next_run_at = compute_initial_next_run(trigger_kind, &trigger_spec, now)?;
                let expires_at = params
                    .get("expires_in")
                    .and_then(Value::as_str)
                    .and_then(|d| cron::parse_duration_ms(d).ok())
                    .map(|ms| now + ms);
                let mut automation = self.db.create_automation(NewAutomationInput {
                    bot_id: rec.id,
                    name: name.to_string(),
                    trigger_kind: trigger_kind.to_string(),
                    trigger_spec,
                    target_chat_mode,
                    prompt,
                    linked_item_id: params.get("linked_item_id").and_then(Value::as_i64),
                    next_run_at,
                    expires_at,
                })?;
                let cur_host = self.local_host_name();
                normalize_automation_bot_ref(&mut automation, &cur_host);
                Ok(json!({ "automation": automation }))
            }
            "auto.update" => {
                let id = req_str(&params, "id")?;
                let existing = self
                    .db
                    .get_automation(id)?
                    .ok_or_else(|| format!("automation_not_found: '{id}'"))?;
                let name = match params.get("name") {
                    Some(v) => v
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| "invalid_params: 'name' cannot be empty".to_string())?
                        .to_string(),
                    None => existing.name.clone(),
                };
                let trigger_kind = match params.get("trigger_kind") {
                    Some(v) => v
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            "invalid_params: 'trigger_kind' cannot be empty".to_string()
                        })?
                        .to_string(),
                    None => existing.trigger_kind.clone(),
                };
                let trigger_spec = match params.get("trigger_spec") {
                    Some(v) => v.clone(),
                    None => existing.trigger_spec.clone(),
                };
                let target_chat_mode = match params.get("target_chat_mode") {
                    Some(v) if !v.is_null() => {
                        let m = v.as_str().map(str::trim).unwrap_or("");
                        if m != "home" && m != "new" {
                            return Err(
                                "invalid_params: target_chat_mode must be 'home' or 'new'".into(),
                            );
                        }
                        m.to_string()
                    }
                    _ => existing.target_chat_mode.clone(),
                };
                let prompt = params
                    .get("prompt")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
                    .unwrap_or_else(|| existing.prompt.clone());
                let linked_item_id = if params
                    .as_object()
                    .is_some_and(|m| m.contains_key("linked_item_id"))
                {
                    params.get("linked_item_id").and_then(Value::as_i64)
                } else {
                    existing.linked_item_id
                };
                let now = now_unix_ms();
                let expires_at = if params
                    .get("clear_expires")
                    .and_then(Value::as_bool)
                    == Some(true)
                    || params.get("expires_in").is_some_and(Value::is_null)
                {
                    None
                } else if let Some(d) = params.get("expires_in").and_then(Value::as_str) {
                    Some(now + cron::parse_duration_ms(d)?)
                } else {
                    existing.expires_at
                };
                let enabled = params.get("enabled").and_then(Value::as_bool);
                let computed_next = compute_initial_next_run(&trigger_kind, &trigger_spec, now)?;
                let schedule_changed =
                    trigger_kind != existing.trigger_kind || trigger_spec != existing.trigger_spec;
                let effective_enabled = enabled.unwrap_or(existing.enabled);
                let next_run_at = if schedule_changed {
                    computed_next
                } else if existing.next_run_at.is_none()
                    && effective_enabled
                    && trigger_kind != "tern_event"
                {
                    computed_next
                } else {
                    existing.next_run_at
                };
                let mut automation = self.db.update_automation(UpdateAutomationInput {
                    id: id.to_string(),
                    name,
                    trigger_kind,
                    trigger_spec,
                    target_chat_mode,
                    prompt,
                    linked_item_id,
                    next_run_at,
                    expires_at,
                    enabled,
                })?;
                let cur_host = self.local_host_name();
                normalize_automation_bot_ref(&mut automation, &cur_host);
                Ok(json!({ "automation": automation }))
            }
            "auto.list" => {
                let slug = params.get("slug").and_then(Value::as_str);
                let mut autos = self.db.list_automations(slug)?;
                let cur_host = self.local_host_name();
                for a in &mut autos {
                    normalize_automation_bot_ref(a, &cur_host);
                }
                Ok(json!({ "automations": autos }))
            }
            "auto.toggle" => {
                let id = req_str(&params, "id")?;
                let enabled = params
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let mut automation = self.db.set_automation_enabled(id, enabled)?;
                let cur_host = self.local_host_name();
                normalize_automation_bot_ref(&mut automation, &cur_host);
                Ok(json!({ "automation": automation }))
            }
            "auto.delete" => {
                let id = req_str(&params, "id")?;
                let deleted = self.db.delete_automation(id)?;
                Ok(json!({ "deleted": deleted }))
            }
            "auto.history" => {
                let id = req_str(&params, "id")?;
                let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize;
                let runs = self.db.list_automation_runs(id, limit)?;
                Ok(json!({ "runs": runs }))
            }
            "groups.create" => {
                let name = req_str(&params, "name")?;
                let member_specs: Vec<String> = params
                    .get("members")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let local_name = self.local_host_name();
                let mut resolved = Vec::new();
                for spec in member_specs {
                    if let Ok(br) = tern_bot_proto::BotRef::parse(&spec) {
                        let host = if br.host == "local" {
                            local_name.clone()
                        } else {
                            br.host
                        };
                        let is_remote = !host.eq_ignore_ascii_case(&local_name);
                        let bot_name = if !is_remote {
                            self.db
                                .get_bot_by_slug(&br.slug)?
                                .map(|b| b.name)
                                .unwrap_or_else(|| br.slug.clone())
                        } else {
                            br.slug.clone()
                        };
                        resolved.push((host, br.slug, bot_name, is_remote));
                    }
                }
                let group = self.db.create_group(name, &local_name, &resolved)?;
                Ok(json!({ "group": group }))
            }
            "groups.list" => {
                let groups = self.db.list_groups()?;
                Ok(json!({ "groups": groups }))
            }
            "groups.show" => {
                let id = req_str(&params, "id")?;
                let group = self
                    .db
                    .find_group_by_id_or_name(id)?
                    .ok_or_else(|| format!("group_not_found: '{id}'"))?;
                Ok(json!({ "group": group }))
            }
            "groups.add_member" => {
                let group_id = req_str(&params, "group_id")?;
                let bot_ref_raw = req_str(&params, "bot")?;
                let br = tern_bot_proto::BotRef::parse(bot_ref_raw)?;
                let local_name = self.local_host_name();
                let host = if br.host == "local" {
                    local_name.clone()
                } else {
                    br.host
                };
                let is_remote = !host.eq_ignore_ascii_case(&local_name);
                let bot_name = params
                    .get("bot_name")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
                    .unwrap_or_else(|| {
                        if !is_remote {
                            self.db
                                .get_bot_by_slug(&br.slug)
                                .ok()
                                .flatten()
                                .map(|b| b.name)
                                .unwrap_or_else(|| br.slug.clone())
                        } else {
                            br.slug.clone()
                        }
                    });
                let group =
                    self.db
                        .add_group_member(group_id, &host, &br.slug, &bot_name, is_remote)?;
                Ok(json!({ "group": group }))
            }
            "groups.remove_member" => {
                let group_id = req_str(&params, "group_id")?;
                let bot_ref_raw = req_str(&params, "bot")?;
                let br = tern_bot_proto::BotRef::parse(bot_ref_raw)?;
                let host = if br.host == "local" {
                    self.local_host_name()
                } else {
                    br.host
                };
                let removed = self.db.remove_group_member(group_id, &host, &br.slug)?;
                Ok(json!({ "removed": removed }))
            }
            "groups.messages" => {
                let group_id = req_str(&params, "group_id")?;
                let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
                let messages = self.db.list_group_messages(group_id, limit)?;
                Ok(json!({ "messages": messages }))
            }
            "groups.deliver_mention" => {
                let group_id = req_str(&params, "group_id")?;
                let group_name = params
                    .get("group_name")
                    .and_then(Value::as_str)
                    .unwrap_or(group_id);
                let bot_slug = req_str(&params, "bot_slug")?;
                let author_ref = params
                    .get("author_ref")
                    .and_then(Value::as_str)
                    .unwrap_or("owner");
                let text = params.get("text").and_then(Value::as_str).unwrap_or("");
                let next_depth = params
                    .get("handoff_depth")
                    .and_then(Value::as_u64)
                    .unwrap_or(1);
                let rec = self
                    .db
                    .get_bot_by_slug(bot_slug)?
                    .ok_or_else(|| format!("bot_not_found: '{bot_slug}'"))?;
                let body = crate::groups::group_mention_body(
                    group_name,
                    group_id,
                    author_ref,
                    next_depth,
                    text,
                    &format!("{}/{}", rec.host_name, rec.slug),
                );
                let mail = self.db.send_mail(NewMailInput {
                    from_addr: format!("group:{group_id}"),
                    to_addr: format!("bot:{}/{}", self.local_host_name(), rec.slug),
                    to_chat_id: rec.home_chat_id,
                    run_id: None,
                    dispatch_id: None,
                    item_id: None,
                    msg_type: "group_mention".into(),
                    subject: format!("Group {group_name} mention"),
                    body,
                    payload_json: Some(params.to_string()),
                    reply_to_id: None,
                })?;
                Ok(json!({ "ok": true, "mail": mail }))
            }
            "connectors.create" => {
                let slug = req_str(&params, "slug")?;
                let kind = req_str(&params, "kind")?;
                if !matches!(
                    kind,
                    "telegram" | "slack" | "discord" | "github" | "webhook"
                ) {
                    return Err(format!("invalid_connector_kind: '{kind}'"));
                }
                let config = params
                    .get("config")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let created = self.db.create_connector(&rec.id, kind, config)?;
                Ok(json!({ "connector": created.to_summary() }))
            }
            "connectors.list" => {
                let slug = params.get("slug").and_then(Value::as_str);
                let list: Vec<_> = self
                    .db
                    .list_connectors(slug)?
                    .into_iter()
                    .map(|c| c.to_summary())
                    .collect();
                Ok(json!({ "connectors": list }))
            }
            "connectors.toggle" => {
                let id = req_str(&params, "id")?;
                let enabled = params
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let rec = self.db.set_connector_enabled(id, enabled)?;
                Ok(json!({ "connector": rec.to_summary() }))
            }
            "connectors.delete" => {
                let id = req_str(&params, "id")?;
                let deleted = self.db.delete_connector(id)?;
                Ok(json!({ "deleted": deleted }))
            }
            "members.list" => {
                let slug = params.get("slug").and_then(Value::as_str);
                let members = self.db.list_bot_members(slug)?;
                Ok(json!({ "members": members }))
            }
            "members.set_allowed" => {
                let id = req_str(&params, "id")?;
                let allowed = params
                    .get("allowed")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let member = self.db.set_member_allowed(id, allowed)?;
                Ok(json!({ "member": member }))
            }
            _ => Err(format!("unknown_method: '{method}'")),
        }
    }
}

fn normalize_automation_bot_ref(a: &mut tern_bot_proto::AutomationSummary, local_name: &str) {
    if local_name != "local"
        && let Some((host, slug)) = a.bot_ref.split_once('/')
        && host == "local"
    {
        a.bot_ref = format!("{local_name}/{slug}");
    }
}

fn req_str<'a>(params: &'a Value, field: &str) -> Result<&'a str, String> {
    params
        .get(field)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("invalid_params: missing '{field}'"))
}

fn split_err(err: &str) -> (&str, &str) {
    if let Some((code, msg)) = err.split_once(':') {
        (code.trim(), msg.trim())
    } else {
        ("error", err)
    }
}
