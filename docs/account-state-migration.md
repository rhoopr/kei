# Account-bound state migration

kei names each Apple ID's files, including its state, saved session, lock and
encrypted password, after the exact Apple ID and iCloud region (`com` or `cn`)
in your config. Case, punctuation and Unicode spelling count: kei never treats
two spellings as the same account. Passwords saved in the system keyring stay
under the exact Apple ID.

Each state file records which Apple ID it belongs to. Every command that reads
state checks this, and sync and import also check it against the account
iCloud signs in to. kei does not open or upgrade a file that records no owner
or a different one. A matching file name, photo name or library does not show
which account a file belongs to.

kei v0.24 and older, and icloudpd-rs, did not record the owner. To keep using
a state database from one of them, adopt it as below.

## Adopt an old database

1. Stop every kei process that uses the old database, including commands such
   as `kei status`. Back up the database with its `-wal` and `-shm` files, your
   config and your photos.
2. Make sure the whole database belongs to the Apple ID in your config. If it
   may hold another account's data, or you are not sure, do not confirm.

   For example, a dated backup record that names this database and the one
   Apple ID and region that wrote it, or a deployment history showing that only
   this account ever used that volume, including across restores. A config file
   beside the database does not show this. If you cannot rule out another
   writer, a restore or a reused volume, keep the backup and stop here.
3. Run the command with the path to the old database:

   `kei migrate-state --legacy-db /path/to/legacy.db --confirm-ownership`

   Use the same Apple ID, region and data folder settings as for other
   commands. The command always signs in again with your password and may ask
   for a two-factor code, even when a saved session exists. Without a
   terminal, give a password file or command, and `--code` when asked. If
   sign-in fails, nothing is written; run the command again.
4. Check `kei status` and `kei manifest` before syncing again.

## What adoption does

kei copies the old database, records your Apple ID in the copy and checks the
copy before saving it under the account's name. It never replaces an existing
file. If it reports a filesystem error it is not sure about, check the
destination before you retry. It stops if the old database names a different
Apple ID or region. The old database and its companion files stay where they
are; kei does not merge databases or delete old files. Adoption refuses when
the account already has a `<account>.sync.db`: that file is the account's
state after an upgrade, and an old database beside it is out of date.

The copy keeps everything in the old file. The next sync then upgrades it: it
carries over only the saved copies, and lists every library from the start.
See [What the first sync does](upgrade.md#what-the-first-sync-does).

Old sign-in files are kept and ignored. Adoption clears only the new account
name's saved session. An old encrypted password file is not read or copied: if
you used one, save your password again with `kei password set`. Passwords in
the system keyring under the exact Apple ID, and password files or commands in
your config, keep working. Do not rename old sign-in files to the new names.

Everyone adopting an old database without a recorded owner needs this
confirmation and a fresh sign-in, even when no file names collide. After
adoption, kei reuses the saved session as usual. Do not run an older kei
against the old database afterwards; it is a snapshot from before adoption. A
new account with no old database signs in as usual. If iCloud does not say
which account signed in, adoption stops instead of guessing.

Adoption does not delete photos, decide which old records belong to which
iCloud photo, or take a snapshot of iCloud. [Storage support](storage.md) says
what kei guarantees on each kind of disk.
