# ADR-0096: Per-view Windows VST3 editor DPI hosting

- Status: Accepted
- Date: 2026-10-02

## Context

The previous sandbox process enabled Per-Monitor v2 before vendor DLLs loaded. An editor
parent created in that context disables Windows bitmap stretching. iZotope
Ozone 10 and its Equalizer view do not expose `IPlugViewContentScaleSupport`;
they retain 1130x553 and 1130x470 views before/after attach and draw at 100%.
The previous bridge reported interface absence as success, making it impossible
to distinguish these views from Yamaha/Kontakt/Massive X, which acknowledge scaling.

The SDK's `pluginterfaces/gui/iplugviewcontentscalesupport.h` and generated
`doc/base/classSteinberg_1_1IPlugViewContentScaleSupport.html` require an
acknowledging view to scale its content and dimensions. Before `setFrame`,
`getSize` must report the new dimensions; after it, the view requests
`resizeView` and the host synchronously calls `onSize` through `WM_SIZE`.
Some views finalize their dimensions only after attach (observed with Yamaha).

## Decision

Negotiate each view on the child GUI thread before attaching it. A hidden PMv2
parent supplies the actual initial monitor DPI. Only an explicit `kResultTrue`
acknowledgement selects PMv2 content scaling. Interface absence, `kResultFalse`,
`kNotImplemented`, and other rejection select a new DPI-unaware parent. Reset
the requested content scale to 1.0 for that parent; Windows owns bitmap scaling.
No vendor-name or class-ID exception is used. An acknowledgement is the VST3
contract: dimensions alone cannot prove that a view ignored scaling, because
some views already use the current DPI or finalize their size during attach.

Use `SetThreadDpiAwarenessContext` around parent creation, attach/removal, and
window operations. Enable `DPI_HOSTING_BEHAVIOR_MIXED` while creating the parent.
RAII guards restore both thread settings and cannot move to another thread.
The child process default is DPI-unaware, while its main GUI thread starts in
PMv2 before vendor DLLs load. This distinction is required by the observed
Ozone/NVIDIA OpenGL rendering path: retaining a PMv2 process with an unaware
HWND produced an unscaled lower-left viewport inside a doubled black client
area. With an unaware process default and the same per-view thread contexts,
the whole Ozone surface stretches correctly and Yamaha/Kontakt/Massive X retain
their native PMv2 rendering. This is a measured process-context interaction;
the particular vendor/driver worker's DPI query has not been traced. No driver
injection or process compatibility registry setting is used.

A system-aware fallback would not enlarge a 100% view on the system-DPI monitor
(144 or 192 DPI), so the fallback is unaware.

VST3 `getSize`, `resizeView`, `onSize`, and `checkSizeConstraint` share the
window's coordinates: physical pixels for PMv2, 96-DPI logical pixels for the
bitmap fallback. Window API calls use that HWND's context. The sandbox's
Windows editor open/status/resize protocol remains physical pixels in both
modes; convert at this boundary once, with rounded, overflow-safe arithmetic.
Frame callbacks retain VST3 view units and bypass protocol conversion. The
bitmap stretch is measured with `LogicalToPhysicalPointForPerMonitorDPI`, whose
HWND transform is independent of caller/process awareness; `GetDpiForMonitor`
would incorrectly return 96 for this process default. The PMv2 path retains
content-scale notification on `WM_DPICHANGED` and suggested physical position.
A synchronous `resizeView` during that notification takes precedence over the
suggested dimensions. The unaware path leaves monitor stretching to Windows and
ignores that message rather than applying physical bounds to logical units.

This is GUI hosting only: CommandBus, permissions, project schema, state blobs,
and processing/RT code are unchanged. The existing optional-scale no-op API is
preserved; the new negotiation API distinguishes absence from acknowledgement.

## Consequences and validation

Legacy editor text becomes readable at display scale at the cost of bitmap
blur. Native scaling remains available for acknowledging views. A view that
falsely acknowledges scaling still violates the SDK contract; this policy does
not attempt to infer text size or maintain a vendor blacklist. A view that
rejects scaling before attach uses the bitmap fallback for that editor lifetime.

Windows tests cover mode selection, 96/120/144/192/288-DPI conversions,
rounding/overflow, real HWND coordinate virtualization, context/hosting
restoration, logical frame resizing, physical protocol resizing, hidden/reopen
lifecycle, and ignoring PMv2 bounds in a fallback window. The C++ ABI probe
covers interface absence, acknowledgement, false/not-implemented/error
responses, invalid factors, and balanced interface references.

Real-plug-in screenshots and measured DPI belong to the Task C verification
report. A single display test does not establish mixed-monitor movement or
dynamic display-settings behavior.

References: [Steinberg scaling contract](https://steinbergmedia.github.io/vst3_doc/base/classSteinberg_1_1IPlugViewContentScaleSupport.html),
[Microsoft mixed-mode DPI](https://learn.microsoft.com/en-us/windows/win32/hidpi/high-dpi-improvements-for-desktop-applications),
[mixed hosting behavior](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setthreaddpihostingbehavior).
