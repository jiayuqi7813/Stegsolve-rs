# Inspect the desktop UI

For local GUI testing, build with the `inspection` feature and enable the
listener for one run from a POSIX shell.

```sh
EGUI_INSPECTION=1 cargo run --features inspection
```

This starts egui's inspection listener on `127.0.0.1:5719`. Default builds omit
the plugin. With the feature compiled in, leaving `EGUI_INSPECTION` unset keeps
it off.

To use an MCP client for UI testing, install the bridge for egui 0.38.

```sh
cargo install egui_mcp@0.4.0 --locked
```

Configure the client to launch `egui-mcp` over standard input and output.
Attach to the running app and query the widget tree. For a quick smoke test,
switch from 中文 to English and check that the menu labels change.

Inspection clients can read the UI, capture screenshots and send input.
Keep the listener on loopback and use synthetic images. The separate
[analysis server](../README.md#mcp) does not need inspection enabled.
