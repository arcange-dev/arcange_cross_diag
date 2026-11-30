# Safe cleanup analysis

CrossDiag's Safe Cleanup page is a **review and estimation tool**, not an automatic junk-file remover.

## What is scanned

- Windows: the current user's temporary folder (normally `%LOCALAPPDATA%\Temp`).
- Linux: the current user's `~/.cache` directory.
- macOS: the current user's `~/Library/Caches` directory.

## How the estimate is bounded

- Recursion depth: 3 levels below the candidate root.
- Entries inspected per root: at most 5,000.
- Regular files only are included in byte totals.
- Symbolic links are skipped and never followed.
- Unreadable directories and metadata are skipped, with the overall estimate labelled incomplete/advisory.
- No file contents are opened.

## What it does not scan

CrossDiag deliberately excludes Windows Update stores, system temp folders, restore points, package-manager caches, browser profiles, application databases, logs, downloads and user documents. These locations can contain active data or require application-specific cleanup procedures.

## What the user can do

The app displays path, estimated byte count and file count, then opens the predefined folder in Explorer, the Linux file manager or Finder. The user reviews the contents and uses the operating system or application-specific maintenance tool to remove files.

CrossDiag does not delete, move to Trash, truncate or overwrite files. The displayed byte count is not a guarantee that all bytes are reclaimable or that every file is safe to remove.
