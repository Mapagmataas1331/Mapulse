# Third-party notices

Mapulse is not MIT-licensed. See `LICENSE`. The following components have their own terms.

## LibreHardwareMonitorLib 0.9.6

`mapulse-sensord.exe` is built on [LibreHardwareMonitorLib](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor)
(Mozilla Public License 2.0), compiled in unmodified from its NuGet package. Its source code is available from that
repository. The package's own dependencies are distributed under their respective licenses, listed in the package.

## .NET runtime

`mapulse-sensord.exe` is compiled with .NET Native AOT and contains parts of the [.NET runtime](https://github.com/dotnet/runtime) (MIT).

## Rust crates

`mapulse.exe` statically links open-source Rust crates, including egui, egui-winit, winit, windows, tray-icon, muda,
serde, toml, nvml-wrapper, arboard and rustc-hash. They are licensed under MIT and/or Apache-2.0 (a few dependencies
under compatible permissive licenses such as BSD, ISC, Zlib or Unicode-3.0). `cargo tree` lists the full set;
each crate's license is in its `Cargo.toml` and on crates.io.

## Not bundled

- **PawnIO** (driver used for CPU and motherboard sensors) by namazso is not redistributed. When the user sets up driver
  sensors, its official installer is downloaded from [github.com/namazso/PawnIO.Setup](https://github.com/namazso/PawnIO.Setup),
  verified against a fixed SHA-256, and run.
- **NVIDIA NVML** (`nvml.dll`) is loaded from the installed NVIDIA driver.
- **HWiNFO** is optional and only read through its shared memory when the user runs it.
- Fonts are the Windows system fonts (Segoe UI, Bahnschrift); none are bundled.
