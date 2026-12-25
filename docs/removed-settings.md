# Removed settings

This page lists the commands, flags, environment variables and config keys that kei no longer accepts, by the release that removed them, and what to use now.

kei refuses a removed command, flag or config key before it signs in or writes anything, and doesn't change your config. The message names what to remove. A config can hold several removed keys, but kei reports one per run, so run `kei config show --config /path/to/config.toml` again after each fix until it prints your settings.

If you are upgrading an existing backup, follow the [upgrade checklist](upgrade.md) first. For the current settings, see [Configuration](configuration.md) and [`example.config.toml`](../example.config.toml).

## v0.31

| Removed | Use now |
|---|---|
| `kei import-existing --force-empty`, `KEI_FORCE_EMPTY` | Nothing. When iCloud lists no photos, `import-existing` stops: try again later, or run `kei sync` if the library really is empty. kei ignores the variable. |
| The metric `kei_db_summary_read_failures_total` | The warning in kei's log when it cannot read its record. |

`--repair-truncated`, `kei import-existing --recent` and `kei doctor --missing-reference-inventory` stopped working in v0.30 and are now removed. See [the v0.30 list](#commands-and-flags) for what to use instead.

These `report.json` fields described settings kei no longer has. Update scripts and dashboards that read them.

| Removed from `options` | Use now |
|---|---|
| `resolution`, `live_resolution`, `edited`, `alternative`, `raw_policy`, `force_resolution` | Nothing. They always had the same value. |
| `skip_videos`, `skip_photos` | `options.media`, which lists `photos`, `videos` and `live-photos` when they are saved. |
| `set_exif_datetime`, `set_exif_orientation`, `set_exif_rating`, `set_exif_gps`, `set_exif_description`, `embed_xmp`, `xmp_sidecar`, `include_albums`, `include_people` | `options.metadata_embed` and `options.metadata_sidecar`, which list the fields kei writes. |

## v0.30

v0.30 replaced the sync engine. It saves every available full-resolution original, current edit and RAW/JPEG pair for each photo it selects, so the settings that chose sizes and versions are gone. It also stopped managing services.

### Config file

| Removed | Use now |
|---|---|
| A config without `config_version`, or with `config_version = 1` from an early v0.30 beta | Add `config_version = 2` at the top of the file, after you [update the config](upgrade.md#update-the-config). |
| `[photos].resolution`, `live_resolution`, `live_photo_mode`, `edited`, `alternative`, `raw_policy`, `force_resolution` | Remove them. To leave out one part of each Live Photo, use `[filters].exclude` with `live-photo-stills` or `live-photo-videos`. |
| `[filters].media` | `[filters].exclude`, which takes `photos`, `videos`, `live-photo-stills` and `live-photo-videos`. For example, `media = ["photos", "live-photos"]` becomes `exclude = ["videos"]`. |
| `[photos].edited_naming = "primary"` | `[photos].edited_as_primary = true`. See [Edited filenames](edited-primary.md). |
| `[metadata].set_exif_datetime`, `set_exif_rating`, `set_exif_gps`, `set_exif_description`, `embed_xmp`, `xmp_sidecar`, and from the v0.30 betas `set_exif_orientation`, `include_albums`, `include_people` | `[metadata].embed` and `[metadata].sidecar`. kei's error prints the lines that write the same output; see [configs from before v0.30](metadata.md#configs-from-before-v030). |
| `[filters].recent`, `[filters].recent_scope` | Fixed dates in `[filters].skip_created_before` and `skip_created_after`. |
| Relative dates such as `"30d"` in `skip_created_before` or `skip_created_after` | A fixed date such as `"2025-01-01"`, or a date and time such as `"2025-01-01T14:30:00"`. |
| `[filters].filename_exclude` | Nothing. Choose photos by library, album or date instead. |
| `[download.retry]` (`per_transfer`, `per_asset`) | Nothing. A failed download is retried 3 times in a row, then again on later syncs. |
| `[download].temp_suffix` | Nothing. Partial downloads always end in `.kei-tmp`. Files left with another suffix are safe to delete while kei is not running. |
| `[download].legacy_preservation_allow_hardlinks` | Nothing. Remove it. |
| `[import]` (`strict`) | Nothing. `kei import-existing` adopts files only at their planned paths with the expected size. |
| `[watch].reconcile_every_n_cycles` | Run `kei reconcile` on your own schedule if you want that check. |
| `[watch].pid_file` | Ask the program that runs kei, such as systemd or Docker. kei's lock on each account already stops a second kei for that account. |

Removing `recent` or a date limit without replacing it can select much more of your library. To try kei on part of it, set both dates, such as `skip_created_before = "2025-01-01"` and `skip_created_after = "2025-01-07"`.

### Commands and flags

| Removed | Use now |
|---|---|
| `kei install` (`--user`, `--system`, `--dry-run`) | Start `kei service run` from systemd, launchd, Task Scheduler or Docker. See [Background sync](background-sync.md). A service that `kei install` set up on Linux or macOS keeps working. |
| `kei uninstall` (`--purge`) | [Remove a service an earlier kei install set up](background-sync.md#remove-a-service-an-earlier-kei-install-set-up). |
| `kei service status` | Ask the program that runs kei, such as `systemctl --user status kei`, `launchctl print`, Task Scheduler or `docker compose ps`. `kei status` still shows the backup. |
| The Windows service that `kei install` registered | It fails to start with error 1053. Delete it with `sc.exe delete com.rhoopr.kei` and [use Task Scheduler](background-sync.md#windows). |
| `kei sync --retry-failed` | `kei sync`. Every sync retries failed downloads along with new work. |
| `--recent`, `--recent-scope` on `kei sync` and `kei service run` | `--skip-created-before` and `--skip-created-after` with fixed dates. |
| `kei import-existing --recent` | Run it without `--recent`. It checks the whole selected library. |
| `kei import-existing --strict` | Run it without `--strict`. |
| `--repair-truncated` on `kei sync` and `kei service run` | `kei reconcile --inspect-path PATH`, then `--confirm-damage` with the fingerprint it prints, then `kei sync`. See [Repair a confirmed damaged copy](backup-maintenance.md#repair-a-confirmed-damaged-copy). |
| `kei reconcile trust-legacy-files` | `kei sync`. The command still exists but only says so. |
| `kei doctor --missing-reference-inventory` | Run `kei doctor` without it. |
| `KEI_NO_AUTO_CONFIG` | Nothing. kei no longer writes a config file on its own, so you can remove it. |

`kei status` no longer prints a `Service:` line, and `kei config setup` no longer asks for a PID file, a retry count or a reconcile interval.

### Report, notification and metrics fields

These always read zero or false with the v0.30 engine and were removed. Update scripts and dashboards that read them.

- `report.json` `stats`: `api_total_at_start`, `api_total_at_start_partial`, `skipped`, `disk_bytes_written`, `metadata_capture_revision`, `metadata_capture_refreshed`, `metadata_capture_failures`, `metadata_capture_remaining`, `metadata_capture_unresolved`, `metadata_capture_deferred`, `unattributed_legacy_assets`, `unattributed_legacy_pending`, `state_write_failures`, `enumeration_errors`, `count_probe_failures`, `stale_pending_pruned`, `pagination_shortfall_warnings`, `pagination_shortfall_assets`, `tail_probes`, `count_undercount_assets`, `enumeration_incomplete`, the `inventory_drop_*` fields, the `sync_token_*` fields, `same_cycle_recovery_attempts`, `same_cycle_recovery_successes`, `photos_downloaded` and `videos_downloaded`.
- `report.json` `options.username`. Take the Apple ID from your own config.
- Notification script variables: `KEI_SKIPPED` and the `KEI_SKIPPED_*` variables, `KEI_DISK_BYTES`, `KEI_STATE_WRITE_FAILURES`, `KEI_ENUMERATION_ERRORS`, `KEI_PAGINATION_SHORTFALL_WARNINGS`, `KEI_PAGINATION_SHORTFALL_ASSETS`, `KEI_SYNC_TOKEN_BLOCKED` and `KEI_SYNC_TOKEN_BLOCK_REASON`.
- `/metrics`: `kei_sync_skipped`, `kei_sync_disk_bytes_written`, `kei_sync_state_write_failures`, `kei_sync_enumeration_errors`, `kei_sync_pagination_shortfall_warnings`, `kei_sync_pagination_shortfall_assets`, `kei_sync_token_blocked_cycles`, `kei_sync_tail_probes`, `kei_sync_count_undercount_assets`, `kei_sync_same_cycle_recovery_attempts`, `kei_sync_same_cycle_recovery_successes`, `kei_state_mark_downloaded_zero_rows_total`, `kei_state_mark_failed_zero_rows_total`, `kei_sync_checkpoint_decisions_total`, `kei_sync_targeted_record_lookups_total` and `kei_sync_transfers_deferred_after_checkpoint_total`.
- `health.json` and `/healthz`: `unattributed_legacy_assets` and `unattributed_legacy_pending`.

`kei_sync_assets_seen_total` was also removed. It added the library size after every cycle; `kei_db_last_sync_assets_seen` has the same number.

See [Monitoring](monitoring.md) for the fields kei writes now.

## v0.22

- Running `kei` with no command prints help instead of starting a sync. Use `kei sync --config /path/to/config.toml` in scripts and scheduled jobs.
- kei no longer renames an old `.credential-key` file. If you still have one from before v0.6.2, rename it to `.kei-state` before using the encrypted-file password store.
- kei no longer copies config, sessions or state from old `icloudpd-rs` folders. Copy what you need into kei's folder, or the container's `/config`, yourself.

## v0.20

v0.20 moved settings you keep into the config file. Command-line flags became one-run controls, and environment variables were kept for passwords, file locations and container setup.

Removed flags stop with `unexpected argument` and a note to move the setting into `config.toml`. kei ignores the removed environment variables. When it stops for a missing download folder, it names the ones it found. `KEI_LIBRARY` is among them for sync, but still applies to `kei list albums`.

The tables give the v0.20 replacement only where it still applies. Where v0.30 removed that too, the right column says what to use now.

### Account and folders

| Removed | Use now |
|---|---|
| `--username` | `[auth].username`, or `ICLOUD_USERNAME` |
| `--domain` | `[auth].domain` |
| `--data-dir`, `--cookie-directory`, `[auth].cookie_directory` | `data_dir`, or `KEI_DATA_DIR` |
| `--download-dir`, `-d`, `--directory`, `KEI_DOWNLOAD_DIR`, `KEI_DIRECTORY` | `[download].directory` |
| `--folder-structure`, `KEI_FOLDER_STRUCTURE` | `[download].folder_structure` |
| `{album}` in `--folder-structure` or `[download].folder_structure` | `[download].folder_structure_albums = "{album}/..."` |
| `--folder-structure-albums`, `KEI_FOLDER_STRUCTURE_ALBUMS` | `[download].folder_structure_albums` |
| `--folder-structure-smart-folders`, `KEI_FOLDER_STRUCTURE_SMART_FOLDERS` | `[download].folder_structure_smart_folders` |

### What to back up

| Removed | Use now |
|---|---|
| `--album`, `-a`, `KEI_ALBUM`, `[filters].album` | `[filters].albums = ["Name"]` |
| `--exclude-album`, `KEI_EXCLUDE_ALBUM`, `[filters].exclude_albums` | `[filters].albums = ["!Name"]` |
| `--smart-folder` | `[filters].smart_folders = ["Favorites"]` |
| `--library` on `kei sync`, `KEI_LIBRARY` for sync, `[filters].library` | `[filters].libraries = ["primary"]`. `kei import-existing --library` and `kei list --library` still exist; `KEI_LIBRARY` now only applies to `kei list albums`. |
| `--unfiled` | `[filters].unfiled` |
| `--skip-videos`, `KEI_SKIP_VIDEOS` | `[filters].exclude = ["videos"]`. In v0.20 to v0.26 this was `[filters].media`. |
| `--skip-photos`, `KEI_SKIP_PHOTOS` | `[filters].exclude = ["photos"]` |
| `--skip-live-photos`, `KEI_SKIP_LIVE_PHOTOS`, `[filters].skip_live_photos` | `[filters].exclude = ["live-photo-stills", "live-photo-videos"]` |
| `--live-photo-mode` | `[filters].exclude`: `image-only` becomes `["live-photo-videos"]`, `video-only` becomes `["live-photo-stills"]`, `skip` becomes both. |
| `--filename-exclude`, `KEI_FILENAME_EXCLUDE` | Nothing since v0.30. |

### Sizes and file names

| Removed | Use now |
|---|---|
| `--size`, `--force-size` | Nothing since v0.30. kei saves every full-resolution original, edit and RAW/JPEG pair. |
| `--live-photo-size` | Nothing since v0.30. |
| `--align-raw` | Nothing since v0.30. Both files of a RAW+JPEG pair are saved. |
| `--live-photo-mov-filename-policy` | `[photos].live_photo_mov_filename_policy` |
| `--file-match-policy` | `[photos].file_match_policy` |
| `--keep-unicode-in-filenames` | `[photos].keep_unicode_in_filenames = true` |

### Downloads, background sync and monitoring

| Removed | Use now |
|---|---|
| `--threads`, `--threads-num`, `KEI_THREADS`, `KEI_THREADS_NUM`, `[download].threads_num` | `[download].threads` |
| `--bandwidth-limit`, `KEI_BANDWIDTH_LIMIT` | `[download].bandwidth_limit` |
| `--temp-suffix`, `KEI_TEMP_SUFFIX` | Nothing since v0.30. Partial downloads end in `.kei-tmp`. |
| `--max-retries`, `KEI_MAX_RETRIES`, `[download.retry].max_retries` | Nothing since v0.30. |
| `--max-download-attempts`, `KEI_MAX_DOWNLOAD_ATTEMPTS`, `[download.retry].max_download_attempts` | Nothing since v0.30. |
| `--retry-delay`, `KEI_RETRY_DELAY`, `[download.retry].delay` | Nothing. |
| `--watch-with-interval`, `KEI_WATCH_WITH_INTERVAL` | `[watch].interval`. `kei service run` syncs once a day when it is not set. |
| `--notify-systemd`, `KEI_NOTIFY_SYSTEMD` | `[watch].notify_systemd` |
| `--pid-file`, `KEI_PID_FILE` | Nothing since v0.30. |
| `--reconcile-every-n-cycles`, `KEI_RECONCILE_EVERY_N_CYCLES` | Nothing since v0.30. Run `kei reconcile` on your own schedule. |
| `--notification-script`, `KEI_NOTIFICATION_SCRIPT` | `[notifications].script` |
| `--report-json`, `KEI_REPORT_JSON` | `[report].json`. kei still sets `KEI_REPORT_JSON` for the notification script. |
| `--http-bind` | `[server].bind` |
| `--http-port`, `KEI_HTTP_PORT`, `--metrics-port`, `KEI_METRICS_PORT`, `[metrics].port` | `[server].port` |
| `[download].no_progress_bar` | `[ui].progress_bar = false` |

### Metadata

v0.20 moved these flags to switches in `[metadata]`. v0.30 replaced the switches with two lists; see [configs from before v0.30](metadata.md#configs-from-before-v030).

| Removed | Use now |
|---|---|
| `--set-exif-datetime` | `capture-date` in `[metadata].embed` |
| `--set-exif-rating` | `rating` in `[metadata].embed` |
| `--set-exif-gps` | `location` in `[metadata].embed` |
| `--set-exif-description` | `description` in `[metadata].embed` |
| `--embed-xmp` | `title` and `keywords` in `[metadata].embed` |
| `--xmp-sidecar` | `[metadata].sidecar = ["capture-date", "rating", "location", "description", "title", "keywords"]` |

### Commands

| Removed | Use now |
|---|---|
| `--auth-only` | `kei login` |
| `--list-albums`, `-l` | `kei list albums` |
| `--list-libraries` | `kei list libraries` |
| `--reset-sync-token`, `--no-incremental` | `kei reset sync-token`, then `kei sync` |
| `kei setup` | `kei config setup` |
| `kei retry-failed` | `kei sync`. It retries failed downloads on its own. |
| `kei reset-state` | `kei reset state` |

See [Commands](commands.md) for what each current command does.
