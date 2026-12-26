# Test module

`testmodule` is a small named-service program used by the module-manager tests. Build the normal binary with `make testmodule_image`; the same target also builds the fallback variant with the `fallback` feature.

It registers `test-module` through `Service::register_module`, reports ready, and answers requests. A normal request returns `current` or `fallback`, according to the build variant. `crash` exits with a fault status, `hang` busy-loops without a heartbeat, and `end` returns normally. The module name `never-ready` loops before registration. The service uses a 400-tick receive timeout and calls `alive` after each timeout.

The PC disk test installs current and fallback copies under `/MantOS/kernel/current` and `/MantOS/kernel/fallback`. The Pi test image adds them only with `kernel/arm/rust/build.py --system --test-modules`; normal Pi images omit them.
