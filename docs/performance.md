# Performance

How long a sync takes depends mostly on iCloud: how fast Apple answers, how much it lets kei download at once, and your connection. kei's own work is small next to that. This page gives the numbers measured so far and how to measure your own.

## What to expect

A first sync lists the whole library, then downloads every photo. On the 38,000-record test account (each photo is about two records), listing took about 6 minutes, measured in November 2026 ([#1142](https://github.com/rhoopr/kei/pull/1142)). Downloads then take as long as your connection and iCloud allow. A library of tens of thousands of photos can take hours.

A sync after that reads only the changes since the last one and downloads only new or changed photos. With nothing changed, it takes seconds.

If iCloud refuses kei as busy, kei waits and tries again, which slows the sync. See [When iCloud is busy](how-sync-works.md#when-icloud-is-busy).

## kei's own overhead

`just bench` runs the release build of kei against a local fake iCloud that answers at once, so it measures only kei's own work: listing, planning, writing files and recording them. Real syncs are much slower. The photos are written to a temporary folder, which on the machine below is in memory, so disk speed is not measured either.

| | First sync | Repeat sync, nothing changed |
|---|---|---|
| 1,000 photos of 256 KiB | 0.98 s (listing 0.28 s), 1,016 photos/s, 254 MiB/s, peak memory 51 MiB | 0.02 s, peak memory 27 MiB |
| 10,000 photos of 64 KiB | 6.65 s (listing 1.51 s), 1,503 photos/s, 94 MiB/s, peak memory 43 MiB | 0.05 s, peak memory 29 MiB |

Measured with kei 0.31.0-dev in December 2026, on an AMD Ryzen 9 3900X (12 cores) with 32 GB of memory, Linux, `threads = 10`. Peak memory is kei's own, which only Linux reports.

These numbers show that kei is not the slow part. Compare listing 10,000 photos here in 1.5 seconds with about 6 minutes for 19,000 photos from iCloud.

## Measure your own

From a source checkout:

```sh
just bench               # 1,000 photos of 256 KiB
just bench 10000 64K     # 10,000 photos of 64 KiB
```

It prints a table and writes `target/bench.json` with the same numbers and the requests kei sent by type. The fake holds every photo in memory, so `PHOTOS` times `SIZE` must fit in memory.

To time a real sync, run `kei sync` with `[report].json` set: the report's `stats` has `elapsed_secs`, `downloaded` and `bytes_downloaded`. See [JSON report](monitoring.md#json-report).
