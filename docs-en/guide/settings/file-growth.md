# File growth monitoring

File growth monitoring helps you catch rapidly growing logs and other unusually large files before they consume your available disk space. It runs locally on Windows, reads file metadata only, and is off by default. It never deletes a file, stops a process, or enforces a disk quota.

> The images below are actual, unmodified screenshots of the Argus Windows UI, captured on an isolated Windows VM in English with synthetic test data (no personal files or paths). Live file-observer checks are reported separately in **Windows verification**.

## Enable monitoring

1. Open **Settings**, then select **File growth**. If necessary, type `File growth` in the settings search box.
2. Under **Watched folders**, click **Add folder** and choose the directory where your application writes its logs. Subfolders are included. Add up to eight folders; prefer specific log or work directories rather than an entire drive.
3. Set **File size limit** and **Growth limit per minute**. A value of **Off** disables that individual limit. At least one threshold is required to enable monitoring.
4. Turn on **Monitor file growth**. Wait until the folder status is **Watching**.

You can also turn on **Monitor file growth** before adding any folders. The **Watched folders** card then displays **Monitoring requires at least one folder.** The switch stays on, but no folders are watched until you add one. Removing the last folder returns the monitor to this waiting state without switching it off.

**Default state:** monitoring is Off.

![Argus File growth settings with monitoring Off and no folder](../../../docs/images/guide/file-growth-en-disabled.png)

**Waiting for a folder:** monitoring is On; the prerequisite warning is displayed.

![Argus File growth settings with monitoring On and the missing-folder warning](../../../docs/images/guide/file-growth-en-waiting-for-folder.png)

**Folder configured:** this screenshot shows a sample folder added while monitoring is still Off. Enable the switch to begin monitoring.

![Argus File growth settings with the sample Contoso Logs folder configured and two threshold selectors](../../../docs/images/guide/file-growth-en-configured.png)

### Which limits should I use?

| Setting | Default | What it detects |
| --- | ---: | --- |
| File size limit | 100 MiB | A file reaches the selected total size, including a large file that already exists when monitoring starts. |
| Growth limit per minute | 500 MiB | The observed net growth of a file reaches the selected amount within a rolling one-minute window. |

Use both limits for ordinary log monitoring. For example, a 100 MiB file limit and a 50 MiB growth limit per minute will flag both an already large log and a quickly expanding log. For a small project, lower the limits to 20 MiB and 10 MiB per minute. Choose thresholds appropriate for files that are expected to be large. The limits are independent: exceeding either one can trigger an alert.

## Read alerts and locate the file

Scroll to **Recent alerts**. Each alert identifies which limit was reached, the file path, observed size, growth and time.

![Argus recent-alerts panel showing a sample file, Both limits reached, size and growth, actions and incomplete coverage](../../../docs/images/guide/file-growth-en-alert.png)

This screenshot uses a synthetic example to show both an alert and the **Incomplete coverage** warning. The file path and values are test data; the real file-observer tests below used separate disposable 6 MiB logs.

- **Show in Explorer** opens the file location so you can examine it.
- **Find open handles** uses Argus's existing file-handle lookup to identify processes that may be using the file. An open handle does not prove which process is writing to it.
- **Clear alerts** clears the current session's alert list. It does not delete the file or disable monitoring.

Windows notifications are rate-limited and are available when the Argus tray icon is displayed. The monitor continues while Argus runs in the background. Fully quitting Argus stops monitoring. A limit that remains exceeded does not generate an alert on every file change.

## Folder status and troubleshooting

| Status | Meaning |
| --- | --- |
| Disabled | Monitoring is not enabled. |
| Starting | The observer is starting or establishing its baseline. |
| Watching | The folder is being watched. |
| Incomplete coverage | Monitoring has detected a limit or event loss; some files or changes may not be covered. |
| Unavailable | The folder could not be watched. Check that the folder exists and that the current user can access it. |

If the alert panel reports that some events or alerts were lost, do not assume there are no other growing files. Where possible, Argus attempts to rescan affected folders. Use smaller, more focused folders to reduce monitoring overhead.

## Try it safely on Windows

This optional test creates only a small, disposable log, not a multi-gigabyte file. Open PowerShell as a normal user and create a fresh temporary folder:

```powershell
$testDir = Join-Path $env:TEMP ('Argus-growth-test-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $testDir | Out-Null
$testDir
```

In Argus, add this folder, select **5 MiB** as the file size limit and **Off** for the growth limit, enable monitoring and wait for **Watching**. Then run the following in the same PowerShell window:

```powershell
$log = Join-Path $testDir 'test.log'
$chunk = New-Object byte[] (1MB)
$stream = [System.IO.File]::Open($log, 'CreateNew', 'Write', 'ReadWrite')
try {
    1..6 | ForEach-Object {
        $stream.Write($chunk, 0, $chunk.Length)
        $stream.Flush()
        Start-Sleep -Seconds 2
    }
    Start-Sleep -Seconds 15
} finally {
    $stream.Dispose()
}
```

Expected result: a **Size limit reached** alert for `test.log` appears in **Recent alerts**. While PowerShell holds the file open, **Find open handles** may identify it. Verify the file path using **Show in Explorer**. To finish, remove the disposable folder from Watched folders, restore your chosen limits, and delete just the test folder if you no longer need it.

To test growth independently, use a fresh folder and file, set the file size limit to **Off** and growth to **5 MiB**, establish the baseline with an empty file, and append 6 MiB to that file over a few seconds. A **Growth limit reached** alert is expected once sufficient growth has been observed.

## Privacy and limitations

- File contents are never inspected by this monitor. Folder paths and monitor settings stay local; they are not exported with the configuration.
- Recent alerts are held in memory, up to 128 entries per session. Clearing alerts or quitting removes that history.
- The observer has bounded scan, file-tracking and alert capacity. It skips reparse points, and marks incomplete or unavailable coverage where appropriate. An overwritten, truncated or replaced file needs a fresh baseline; a newly observed file may not have enough history to establish its previous growth.
- This feature is an early warning system, not a replacement for log rotation, disk quotas, backups or application-level error handling.

## Capture real Windows screenshots

For contributors: the feature branch already contains a fixture scenario in [`tools/window-probe/steps/file-growth.json`](../../../tools/window-probe/steps/file-growth.json). It exercises disabled, enabled without folders (waiting), configured and alert states, using synthetic data rather than exposing personal paths or logs. It does not verify the live disk observer.

On a Windows computer with an interactive desktop, Git, the repository's Rust/MSVC build prerequisites and Node/pnpm, check out this documentation branch. From the repository root, install the JavaScript dependencies and build the capture probe:

```powershell
pnpm install --frozen-lockfile
cargo build --locked --release -p argus-window-probe --features capture
```

Use the already built executable by setting `$exe` to its actual path:

```powershell
$exe = 'C:\path\to\Argus-0.9.2-file-growth-x64.exe'
node scripts/ui-shots.mjs file-growth-en tools/window-probe/steps/file-growth.json --executable $exe --theme light --language en-US
```

The existing script writes PNG captures and its assertion/layout reports to `target/native-validation/file-growth-en`. Inspect `results.json` and `findings.json` before using the images. The fixture intentionally displays an incomplete-coverage example. The four images in this guide are verified captures from this scenario. On the Windows VM, both interaction assertions passed, with no reported layout findings, errors or foreground violations. See [UI verification](../../development/gpui/verification.md#screenshots-and-recordings) for details.

## Windows verification

The Windows x64 test executable built from commit [`aa7862a`](https://github.com/s2005/Argus/commit/aa7862a6c4ea959f90652d83ce6255b82efd96a8) was launched on a Windows VM on December 24, 2026. Its SHA-256 matched the delivered build. The following checks used the actual application's settings and live file observer, not the screenshot fixture.

| Check | Result | Observation |
| --- | --- | --- |
| Enable before choosing a folder | Pass | Monitor stayed On; the red prerequisite warning appeared. |
| Add a disposable folder | Pass | Status changed to Watching. |
| File size limit: 5 MiB, growth Off | Pass | A staged 6 MiB log triggered Size limit reached; the alert reported 6 MiB size. |
| Growth limit: 5 MiB/min, size Off | Pass | A separate empty file was observed, then grew by 6 MiB; Growth limit reached appeared. |
| Remove the final folder | Pass | Monitor stayed On, the prerequisite warning returned, and the old folder's alerts were removed. |
| Tray notifications, Explorer and handle-lookup actions | Not run | The alert action controls were visible; they were not exercised. |

The separate native screenshot harness also passed both interaction assertions and produced the four genuine Windows PNGs above from its isolated fixture. It reported no findings, errors or foreground violations. No GitHub Actions runs were used for either check.
