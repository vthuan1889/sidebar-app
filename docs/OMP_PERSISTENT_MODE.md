# OMP Persistent Mode (Embedded in `tern-bot`)

Tích hợp [MiaAI-Lab/omp-persistent-mode](https://github.com/MiaAI-Lab/omp-persistent-mode) (MIT) **chỉ dành riêng cho harness `omp`** bên trong `tern-bot`. Các harness khác (`agy`, `claude`, `codex`, `opencode`, `hermes`, custom) hoàn toàn không bị ảnh hưởng.

> [!IMPORTANT]
> **Không dùng migration SQLite.** Toàn bộ cấu hình `OmpPersistentConfig` được lưu bên trong JSON `AutomationExecConfig` sẵn có (`app_settings`, `bots.automation_config_json`, `automations.exec_config_json`) với `#[serde(default, skip_serializing_if = "Option::is_none")]`. Khi gỡ bỏ tính năng này không cần rollback DB.

---

## 1. Kiến trúc tổng quan

```text
tern-bot binary (embedded via include_str! from crates/tern-bot/omp-persistent/)
  │
  ├─ ensure_materialized() ──► ~/.tern-bots/runtime/omp-persistent/
  │                               ├── index.ts, lib/*.ts, LICENSE, .stamp (BUILD_ID)
  │                               └── launches/<key>.ts  (per-chat / auto / worker stub)
  │
  ├─ adapters.rs (BotAgent::Omp ONLY) ──► omp --extension <launches/key.ts>
  │
  └─ OMP runtime callback ──► tern-bot omp-persistent-event --payload-b64 <b64>
                                  ├── Worker: cập nhật dispatches.progress_note + gửi mail & Needs You nếu kẹt
                                  ├── Automation: report_automation_run khi done + Needs You nếu kẹt
                                  └── Chat: tạo/gộp Work Item Needs You (tự clear khi resumed/done)
```

- **Local & Remote đồng nhất:** `crates/tern-bot/src/remote_install.rs` tự động đóng gói toàn bộ `crates/tern-bot/` (gồm cả `omp-persistent/`) khi build remote; `build.rs` băm cả `crates/tern-bot/omp-persistent/**/*.ts` + `LICENSE` vào `TERN_BOT_BUILD_ID` nên sửa extension sẽ tự kích hoạt cập nhật.
- **Không dùng PTY env injection:** Cấu hình operator truyền qua file launch stub `.ts` sinh tự động (giữ nguyên `lockedVerify: true` để agent không thể tắt/sửa lệnh kiểm chứng khi đã auto-arm).
- **Restart-safe:** Nếu phiên `omp` đang `active` bị khởi động lại, snapshot nhánh session luôn khôi phục ở trạng thái `paused (restarted)` — không bao giờ tự chạy lại khi chưa có xác nhận của người dùng, và gửi cảnh báo về Command Center.
- **Tự dọn rác:** Thư mục `launches/` tự cắt giữ tối đa 200 file mới nhất hoặc nhỏ hơn 7 ngày.

---

## 2. Cách sử dụng

### Chat `omp` tương tác
Mọi chat/bot dùng `omp` đều được nạp sẵn extension ở chế độ chờ (không tự chạy nền):
- `/persistent status` — xem trạng thái hiện tại.
- `/persistent verify <command>` — đặt lệnh verify operator (chỉ chạy trong `default_cwd` của bot nếu đã cấu hình, nếu không sẽ dùng `cwd` hiện tại).
- `/persistent start [--rounds N] [--minutes M] [--agents K] <objective>` — bắt đầu vòng lặp bền bỉ.
- `/persistent pause [reason]` / `/persistent resume` / `/persistent stop [reason]`.
- `persistent_team` — chạy song song các specialist read-only (`read`, `grep`, `glob`) + reviewer độc lập.

### Automation & Bot/Global Defaults
**Qua Command Center UI** (tự ẩn khi agent khác `omp`):
- **Tự động & Nhóm → Mặc định Automation toàn cục → `OMP Persistent`**
- **Bots → Cài đặt Bot → `OMP Persistent`** (chỉ hiện với bot `omp`)
- **Form tạo/sửa Automation → Ghi đè Agent / Model / Swarm → `OMP Persistent`**

**Qua CLI:**
```powershell
# Đặt mặc định toàn cục
tern-bot auto defaults set --omp-persistent true --omp-max-rounds 15 --omp-max-minutes 45

# Ghi đè cho 1 bot omp
tern-bot set <bot> --auto-omp-persistent true --auto-omp-max-rounds 20 --auto-omp-verify 'cargo test'

# Tạo automation tự chạy bền bỉ kèm verify gate bị khóa
tern-bot auto add --bot <bot> --name 'Fix nightly' --cron '0 3 * * *' --chat new `
  --prompt 'Kiểm tra test fail và sửa triệt để' `
  --omp-persistent true --omp-max-rounds 15 --omp-max-minutes 60 --omp-max-agents 2 `
  --omp-verify 'cargo test' --omp-verify-timeout 60

# Xóa verify gate ở bot/automation
tern-bot set <bot> --auto-omp-verify off
```

### Worker `omp`
```powershell
tern-bot worker start --run <run_id> --agent omp --spec 'Sửa lỗi parser' `
  --repo D:/path/to/repo --persistent --max-rounds 10 --max-minutes 30 `
  --max-agents 2 --verify 'cargo test'
```

> [!WARNING]
> **Tránh xung đột:**
> - Nếu trước đây đã cài standalone `omp plugin install github:MiaAI-Lab/omp-persistent-mode`, hãy gỡ nó (`omp plugin uninstall omp-persistent-mode`) để tránh đăng ký trùng tool `persistent_*` và lệnh `/persistent`.
> - Không bật song song với `/goal` hoặc `/loop` gốc của `omp` (extension sẽ tự pause với lý do `mode-conflict`).

---

## 3. Tắt nhanh (Không sửa code)

- **Tắt toàn cục ngay lập tức:** đặt biến môi trường `TERN_OMP_PERSISTENT_DISABLE=1` (chấp nhận `1`, `true`, `yes`, `on`). Khi biến này bật, `tern-bot` sẽ không nạp `--extension` cho `omp` và không chèn hướng dẫn persistent vào prompt.
- **Tắt từng bot / automation:** chọn `OMP Persistent: Tắt` trong Command Center hoặc chạy `tern-bot set <bot> --auto-omp-persistent false` / `tern-bot auto edit <id> --omp-persistent false`.

---

## 4. Hướng dẫn gỡ bỏ sạch hoàn toàn (Removal Guide)

Mọi điểm chạm trong code có sẵn đều được đánh dấu bằng thẻ **`[omp-persistent`** (`// [omp-persistent]` hoặc `// [omp-persistent:start]` … `// [omp-persistent:end]` trong Rust; `-- [omp-persistent]` trong Luau).

### Bước 1: Xóa 3 đường dẫn độc lập
```powershell
Remove-Item -Recurse -Force crates/tern-bot/omp-persistent
Remove-Item -Force crates/tern-bot/src/omp_persistent.rs
Remove-Item -Force docs/OMP_PERSISTENT_MODE.md
```

### Bước 2: Tìm và xóa toàn bộ block `[omp-persistent` trong 13 file đã chạm
Chạy lệnh kiểm kê:
```powershell
git grep -n "\[omp-persistent"
# hoặc PowerShell nếu không dùng git grep:
Select-String -Path crates\tern-bot-proto\src\*.rs, crates\tern-bot\build.rs, crates\tern-bot\src\*.rs, crates\tern-bot\tests\*.rs, plugin\ui\*.luau -Pattern "\[omp-persistent"
```

Danh sách đầy đủ các file cần xóa block `[omp-persistent]`:
1. `crates/tern-bot-proto/src/extended.rs` — struct `OmpPersistentConfig` + field `omp_persistent` trong `AutomationExecConfig` / `ResolvedAutomationExecConfig`.
2. `crates/tern-bot-proto/src/lib.rs` — field `omp_persistent: None` trong struct literal test + test `omp_persistent_config_serde_normalization_and_cascade`.
3. `crates/tern-bot/build.rs` — quét `omp-persistent/` và hàm `collect_ext_dir`.
4. `crates/tern-bot/src/lib.rs` — dòng `pub mod omp_persistent;`.
5. `crates/tern-bot/src/adapters.rs` — field `omp_extension_file` trong `LaunchOverrides`, tham số `omp_extension_file` trong `build_worker_launch_spec`, nhánh `--extension` trong `BotAgent::Omp`, và các test tương ứng.
6. `crates/tern-bot/src/engine.rs` — hook sinh stub trong `prepare_open_chat_with_options`, `write_automation_prompt_file`, `prepare_worker_start_local`, `workers.write_prompt`, và route RPC `omp_persistent.event`.
7. `crates/tern-bot/src/scheduler.rs` — sinh stub trong `dispatch_automation_execution`.
8. `crates/tern-bot/src/hub.rs` — truyền `agent`/`linked_item_id`/`omp_persistent` khi `start_worker` remote + route `hub.omp_persistent_event`.
9. `crates/tern-bot/src/main.rs` — subcommand ẩn `omp-persistent-event`, cờ `--omp-*` trong `AutoExecArgs` / `Commands::Set`, cờ `--persistent`/`--max-rounds`/… trong `WorkerCommands::Start`, và đoạn merge trong `merge_auto_exec_config`.
10. `crates/tern-bot/tests/orch_auto_groups_connectors.rs` — 2 dòng `omp_persistent: None` trong literal test.
11. `plugin/ui/ui_shared.luau` — giữ/dọn `omp_persistent` trong `default_exec_config`, `clone_exec_config`, `clean_exec_config`.
12. `plugin/ui/ov_auto_ui.luau` — hàm `M.render_omp_persistent_fields` và 2 chỗ gọi trong `render_global_defaults` / `render_form`.
13. `plugin/ui/ov_bots.luau` — 1 chỗ gọi `auto_ui.render_omp_persistent_fields` trong cài đặt bot.

### Bước 3: Dọn file runtime trên local & remote host
**Không cần chỉnh sửa hay migrate `bots.db`** — SQLite JSON decoder tự bỏ qua key `omp_persistent` cũ nếu còn.

```powershell
# Local (Windows)
Remove-Item -Recurse -Force "$env:USERPROFILE\.tern-bots\runtime\omp-persistent" -ErrorAction SilentlyContinue
```
```sh
# Remote (Linux/macOS)
rm -rf ~/.tern-bots/runtime/omp-persistent
```

### Bước 4: Build lại, reload plugin và kiểm chứng sạch
```powershell
cargo test --workspace
cargo build --release --workspace
tern plugin reload sidebar-app
git grep -n "omp.persistent"   # phải trả về 0 dòng
```
