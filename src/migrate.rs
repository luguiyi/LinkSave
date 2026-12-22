//! `linksave migrate`: rename layout-1 battery data files to the layout-2
//! game name (`battery.sav` -> `<game>.sav`) and bump the cloud marker.
//!
//! The migration is per cloud, idempotent and marker-last: every unit is
//! renamed and its meta rewritten before `layout.json` says 2, so a crash
//! leaves a re-runnable cloud (units already renamed are skipped, the marker
//! is still 1).
//!
//! Old clients must stop syncing this cloud before the marker flips: they only
//! understand layout 1.

use serde_json::json;

use crate::config::Config;
use crate::error::{ErrorKind, LinkError, Result};
use crate::hash;
use crate::meta::Meta;
use crate::output::{Outcome, Reporter};
use crate::storage::{DavEntry, MoveOutcome, Storage};
use crate::store::UnitLock;
use crate::sync::{self, Ctx};
use crate::unit::{self, Kind, Layout};

/// One unit whose battery file is renamed.
struct Rename {
    platform: String,
    sha: String,
    game: String,
    from: String,
    to: String,
}

/// One unit the migration deliberately left alone.
struct Skipped {
    platform: String,
    sha: String,
    reason: String,
}

pub fn migrate(ctx: &Ctx, config: &Config, dry_run: bool, rep: &mut Reporter) -> Outcome {
    match run(ctx, config, dry_run, rep) {
        Ok(outcome) => outcome,
        Err(err) => Outcome::error("migrate", &err, None, None),
    }
}

fn run(ctx: &Ctx, config: &Config, dry_run: bool, rep: &mut Reporter) -> Result<Outcome> {
    let _lock = UnitLock::acquire(&ctx.root)?;
    let storage = crate::storage::open(config, rep)?;
    let client = storage.as_ref();
    let _session = if dry_run {
        None
    } else {
        Some(crate::storage::begin_write_session(client, rep)?)
    };

    let Some(layout) = load_layout(client, rep)? else {
        return Err(LinkError::new(
            ErrorKind::Verify,
            "云端没有 layout.json，无法判断布局版本；请先确认这是 linkSlot 云端",
        ));
    };
    if layout.layout >= 2 {
        return Ok(Outcome::noop(
            "migrate",
            format!("云端已是 layout {}，无需迁移", layout.layout),
        )
        .with_data(json!({
            "dry_run": dry_run,
            "from": layout.layout,
            "renamed": [],
            "skipped": [],
        })));
    }
    if layout.layout != 1 {
        return Err(LinkError::config(format!(
            "云端布局版本 {} 不支持迁移（仅支持 1 -> 2）",
            layout.layout
        )));
    }

    let mut renamed = Vec::new();
    let mut skipped = Vec::new();

    for platform in list_dirs(client, rep, &[])? {
        for sha in list_dirs(client, rep, &[platform.as_str()])? {
            let unit_segments = [platform.as_str(), sha.as_str()];
            if !find_entry(client, rep, &unit_segments, "sav", true)? {
                continue;
            }
            let sav_segments = [platform.as_str(), sha.as_str(), "sav"];
            let Some(meta_bytes) = client.get(rep, &with_name(&sav_segments, "meta.json"))? else {
                continue;
            };
            let meta = match Meta::parse(&meta_bytes) {
                Ok(meta) => meta,
                Err(error) => {
                    skipped.push(Skipped {
                        platform: platform.clone(),
                        sha: sha.clone(),
                        reason: format!("meta.json 无法解析：{}", error.message()),
                    });
                    continue;
                }
            };
            if meta.kind != Kind::Sav {
                continue;
            }
            if meta.files.len() != 1 {
                skipped.push(Skipped {
                    platform: platform.clone(),
                    sha: sha.clone(),
                    reason: format!("sav meta 列出 {} 个文件", meta.files.len()),
                });
                continue;
            }
            let from = meta.files.keys().next().cloned().expect("checked above");
            let to = format!("{}.sav", meta.unit.game);
            if from == to {
                continue; // already renamed (a previous run crashed late)
            }
            if from != unit::BATTERY {
                skipped.push(Skipped {
                    platform: platform.clone(),
                    sha: sha.clone(),
                    reason: format!("数据文件 {from:?} 既不是 battery.sav 也不是 {to:?}"),
                });
                continue;
            }
            if find_entry(client, rep, &sav_segments, &to, false)? {
                skipped.push(Skipped {
                    platform: platform.clone(),
                    sha: sha.clone(),
                    reason: format!("目标 {to:?} 已存在，不覆盖"),
                });
                continue;
            }
            renamed.push(Rename {
                platform: platform.clone(),
                sha: sha.clone(),
                game: meta.unit.game.clone(),
                from: from.clone(),
                to: to.clone(),
            });
            if dry_run {
                continue;
            }
            rename_unit(client, rep, &sav_segments, &from, &to)?;
            let mut meta = meta;
            let file = meta.files.remove(&from).expect("checked above");
            meta.files.insert(to.clone(), file);
            meta.aggregate_hash = hash::aggregate_hash(
                meta.files
                    .iter()
                    .map(|(name, file)| (name.as_str(), file.sha256.as_str())),
            );
            sync::put_atomic(
                client,
                rep,
                &with_name(&sav_segments, "meta.json"),
                &meta.to_bytes()?,
            )?;
            rep.progress(format!("已迁移 {platform}/{sha}/sav：{from} -> {to}"));
        }
    }

    let data = json!({
        "dry_run": dry_run,
        "from": 1,
        "to": 2,
        "renamed": renamed
            .iter()
            .map(|rename| json!({
                "platform": rename.platform,
                "rom_sha256": rename.sha,
                "game": rename.game,
                "from": rename.from,
                "to": rename.to,
            }))
            .collect::<Vec<_>>(),
        "skipped": skipped
            .iter()
            .map(|skip| json!({
                "platform": skip.platform,
                "rom_sha256": skip.sha,
                "reason": skip.reason,
            }))
            .collect::<Vec<_>>(),
    });

    if dry_run {
        return Ok(Outcome::noop(
            "migrate",
            format!(
                "试运行：会迁移 {} 个电池存档{}",
                renamed.len(),
                if skipped.is_empty() {
                    String::new()
                } else {
                    format!("（{} 个跳过）", skipped.len())
                }
            ),
        )
        .with_data(data));
    }
    if !skipped.is_empty() {
        return Ok(Outcome::error(
            "migrate",
            &LinkError::new(
                ErrorKind::Verify,
                format!(
                    "{} 个单元未迁移，云端布局保持 1；处理完后可重新运行 migrate",
                    skipped.len()
                ),
            ),
            None,
            None,
        )
        .with_data(data));
    }

    // Marker last: only after every unit is committed.
    let new_layout = Layout {
        layout: 2,
        app: layout.app.clone(),
        units: layout.units.clone(),
    };
    sync::put_atomic(client, rep, &["layout.json"], &new_layout.to_bytes()?)?;
    Ok(Outcome::ok(
        "migrate",
        None,
        format!("已迁移 {} 个电池存档，云端布局升到 2", renamed.len()),
    )
    .with_data(data))
}

fn load_layout(client: &dyn Storage, rep: &mut Reporter) -> Result<Option<Layout>> {
    let Some(bytes) = client.get(rep, &["layout.json"])? else {
        return Ok(None);
    };
    let layout = Layout::parse(&bytes)?;
    layout.validate()?;
    Ok(Some(layout))
}

fn rename_unit(
    client: &dyn Storage,
    rep: &mut Reporter,
    sav_segments: &[&str],
    from: &str,
    to: &str,
) -> Result<()> {
    let from_rel = with_name(sav_segments, from);
    let to_rel = with_name(sav_segments, to);
    match client.move_to(rep, &from_rel, &to_rel)? {
        MoveOutcome::Moved => return Ok(()),
        MoveOutcome::Unsupported => {
            rep.warn("服务器不支持 MOVE，回退为下载 + 重新上传");
        }
        MoveOutcome::Conflict => {
            rep.warn("服务器拒绝 MOVE 覆盖，回退为下载 + 重新上传");
        }
    }
    let bytes = client
        .get(rep, &from_rel)?
        .ok_or_else(|| LinkError::new(ErrorKind::Server, format!("云端缺少 {from}")))?;
    client.put(rep, &to_rel, &bytes)?;
    let written = client
        .get(rep, &to_rel)?
        .ok_or_else(|| LinkError::new(ErrorKind::Server, format!("重新上传后读不到 {to}")))?;
    if written != bytes {
        return Err(LinkError::new(
            ErrorKind::Verify,
            format!("{to} 校验失败，已中止（原文件保留）"),
        ));
    }
    client.delete(rep, &from_rel)?;
    Ok(())
}

fn with_name<'a>(segments: &[&'a str], name: &'a str) -> Vec<&'a str> {
    let mut path = segments.to_vec();
    path.push(name);
    path
}

fn list_entries(
    client: &dyn Storage,
    rep: &mut Reporter,
    segments: &[&str],
) -> Result<Vec<DavEntry>> {
    Ok(client.list(rep, segments)?.unwrap_or_default())
}

fn list_dirs(client: &dyn Storage, rep: &mut Reporter, segments: &[&str]) -> Result<Vec<String>> {
    Ok(list_entries(client, rep, segments)?
        .into_iter()
        .filter(|entry| entry.is_dir)
        .map(|entry| entry.name)
        .collect())
}

fn find_entry(
    client: &dyn Storage,
    rep: &mut Reporter,
    segments: &[&str],
    name: &str,
    want_dir: bool,
) -> Result<bool> {
    Ok(list_entries(client, rep, segments)?
        .into_iter()
        .any(|entry| entry.name == name && entry.is_dir == want_dir))
}
