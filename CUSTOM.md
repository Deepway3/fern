# Fern Custom

Personal Windows fork of [atabits/fern](https://github.com/atabits/fern). No upstream pull request is planned.

## Branches

- `main`: unmodified upstream mirror. Do not develop or build custom releases here.
- `custom`: permanent working branch for personal changes; commits never trigger the custom executable build.
- `build`: on-demand build pointer, created or advanced to the chosen Custom commit only when the owner requests a new EXE.
- `calendar-custom-0.4.2`: historical development branch; preserved for reference, no further development.

Current custom base: upstream v0.4.2 (`81f71bf8b23d2d27d3ba40ffa9db3600117af820`).

## Changes

| ID | Change |
| --- | --- |
| F01 | Calendar items use available vertical space rather than a fixed maximum. |
| F02 | Mouse-wheel navigation in Month and Multi-Week. |
| F03 | Persist last calendar mode and multi-week/multi-day counts per profile. |
| F04 | Scroll by one week in both Month and Multi-Week. Toolbar paging is unchanged. |
| F05 | Smooth 180 ms grid transition; respects reduced-motion preference. |
| F06 | Calendar grid labels increased from 11 to 13 px. Existing 18 px bar height and 2 px gap are preserved. |
| F07 | Disable the upstream application updater in Custom builds, including manual checks/install. Cloud sync remains independent. |
| F10 | Shared custom color wheel, brightness and HEX/RGB preview for projects and tags; retains existing palette and stored colors. |
| F11 | Tag views grouped by project preserve hierarchy and manual order among matching tasks. |
| F12 | Full-strength primary text in dark themes and medium-weight active task/calendar titles; preserves existing 13 px calendar text and 18 px bars. |
| F13 | Right detail pane only: open subtasks by planned end date/time (undated last), then closed subtasks by original scheduled end/deadline newest first, falling back to actual completion/closure if undated; the central task tree, manual order and checklist stay unchanged. |
| F14 | Add subtask appears immediately below the progress bar, above all child tasks in the right detail pane. |
| F15 | Detail checklist: Add item first, then open items and completed items; each group preserves saved checklist order. |
| F16 | Task-list drag is active across the entire row width, including left and right margins; the existing three-line grip appears on hover at the left edge, with the same pointer and task highlight throughout the drag area. Existing nesting and row layout are preserved. |
| F17 | Distinct Windows executable and running-window icon for Fern Custom (blue F/check mark), classic small-size ICO frames for Win32, theme-aware monochrome tray variants, retaining upstream icon assets and main. |
| F18 | Right detail subtasks have the shared task context menu (right-click or ellipsis before Unlink Parent). Duplicate New uses regular duplication, moving an overdue original scheduled end or standalone deadline to seven days from now, preserving duration and other properties. |
| F19 | Task-list Undo keeps one operation while Fern remains open, even after its toast hides. Shared task completion (including repeating occurrences), reopening, Trash/restore, bulk actions and the right detail checklist record exact affected state; conflicts prevent partial reversal. Permanent deletion, text editor history, and unrelated calendar/project/tag edits remain outside the extended Undo. Duplicate New appears between Duplicate and Copy Link in both context menus. |

| F20 | Date tab: enter a number of days from today under the calendar. A calculated Sunday becomes the previous Saturday, while manual Sunday picks, Deadline and other date routes remain unchanged. The date is saved only by OK. The field contains the actual signed day offset of the selected date as normal editable text, without taking focus automatically. An empty date leaves it empty. |

| F21 | Restore the main window on its last monitor (including maximized state), using a stable display identity stored per local profile. Older geometry-only records are supported; disconnected monitors fall back to the primary screen. |

F08 (calendar performance) and F09 (general list drag-and-drop) are deferred by the owner.

## Build and installation

Accumulate changes on `custom` without building an EXE. Only on the owner's explicit request, create or fast-forward the `build` branch to the selected `custom` commit; this push triggers the [Windows workflow](https://github.com/Deepway3/fern/actions/workflows/custom-windows.yml), which runs calendar regression tests, builds the release executable and publishes a ZIP artifact with fern.exe, license and SHA256 checksum. Do not advance `build` for intermediate iterations or documentation changes. If the selected commit is already on `build`, rerun the existing workflow rather than making an empty commit. Keep `main` untouched; the on-demand branch trigger does not depend on workflow_dispatch being available on the default branch.

Use only a successful build; test visible changes locally before adopting it. Close all Fern instances, back up the installed EXE and replace only fern.exe. Do not replace AppData, credentials or profile databases. The GAMES profile starts normally; WORK uses its separate data directory. Custom binaries are unsigned unless a signing process is added.

## Updating the upstream base

Update `main` from upstream without adding custom changes. When an upstream release is wanted, inspect its release notes and merge the selected upstream release tag/commit into `custom` (not into the installed application automatically). Resolve conflicts preserving personal changes and updater protection, update this document, request a build when the owner is ready and test both profiles and Cloud compatibility. Keep the last working EXE until the new build is accepted.

For future small changes, edit the narrowest relevant module, append a short entry here, and wait for the owner to explicitly request a build. No separate development bureaucracy or upstream PRs.
