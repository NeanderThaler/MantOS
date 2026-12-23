# Messages and shared memory

`messages` demonstrates the [named-service interface](../messages.md). Run `make messages_image` and install it as `/bin/messages`.

- `messages serve` offers the `echo` service.
- `messages call TEXT` sends text to that service and prints the answer.
- `messages speed` measures small and 4 KiB requests and moves 1 MiB through shared memory in 64 KiB requests.
- `messages test` checks service and caller termination, a shared-memory round trip, and memory balance.

The implementation is shared with the `worker messages` test commands; the SDK wrapper is in [`mantos_sdk::service`](../../programs/sdk/src/service.rs).
