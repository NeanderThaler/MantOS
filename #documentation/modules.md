# Program modules and fallback

A module is an ordinary ELF program that offers one named service. The kernel starts it with the module name as its only argument. It must register that service and report readiness within five seconds, then report `alive` at least every five seconds. A service can wait for requests with a 400-tick receive timeout and call `alive` after each timeout.

## Files and configuration

`/MantOS/conf/modules.yml` contains a YAML list using service names (`a-z`, `0-9`, and `-`):

```yaml
modules:
  - test-module
```

Without this file there are no modules. A malformed file is logged and ignored. Programs are read from `/MantOS/kernel/current/NAME` and `/MantOS/kernel/fallback/NAME`. A fallback is copied into allocator-owned kernel pages at boot, once, so recovery does not need the disk. If only one version exists, that version is used.

## Writing a module

Use `mantos_sdk::service::Service::register_module("name")` instead of `Service::register`. The helper registers the service and reports ready. In the receive loop, use a finite timeout and call `service.alive()` after timeouts and requests. The test program in [`programs/testmodule`](programs/testmodule.md) answers `version` with `current` or `fallback`; its `crash`, `hang`, and `end` requests exercise recovery. The module name `never-ready` demonstrates a start that never becomes ready.

## Commands and recovery

- `module` lists name, state, version, PID, failures, and elapsed ticks.
- `module start NAME` starts a configured module.
- `module stop NAME` stops it and prevents automatic restart.
- `module replace NAME PATH` starts a candidate beside the running program. The old service remains visible until the candidate is ready, then the registry switches in one step and the old process is ended. A candidate that fails before readiness leaves the old program running.

A crash, fault, end, missing readiness, or missing heartbeat ends the process and starts its fallback. Three failures within 60 seconds leave the module off. The manager uses existing kernel threads and bounded event waits; it has no dedicated thread. Program loading follows `runtime::start`, including its interrupt and address-space handling.

The PC and the emulated Pi test image include `test-module`. The normal Pi image does not include the test files.
