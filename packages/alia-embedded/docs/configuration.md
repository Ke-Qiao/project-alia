# Embedded Configuration

`alia-embedded` can boot with compiled defaults when `config/embedded.toml` is
missing. User-editable settings live in the config file; runtime-owned state is
stored in SQLite.

## Config Path

By default, the binary looks for:

```text
config/embedded.toml
```

Override with:

```bash
export ALIA_EMBEDDED_CONFIG_PATH=config/embedded.toml
```

## Main Sections

The example file is `config/embedded.example.toml`.

| Section | Purpose |
| --- | --- |
| `[runtime]` | Provisioning/local-dev mode and runtime behavior. |
| `[identity]` | Device id, friendly name, keypair path. |
| `[discovery]` | mDNS/BLE advertisement plus physical binding confirmation policy. |
| `[dev]` | Explicit, loopback-only local development binding bypass. |
| `[audio]` | Capture/playback backend, devices, rates, buffers, and volume defaults. |
| `[audio_debug]` | Optional WAV recording for diagnosing capture/playback. |
| `[wakeword]` | sherpa-onnx keyword spotting model and keyword config. |
| `[edge_stt]` | Local ASR language, model paths, and timing. |
| `[vad]` | sherpa-onnx/Silero VAD model and endpoint thresholds. |
| `[direct_response]` | Local response directory and matching behavior. |
| `[continuous_dialogue]` | Follow-up listening windows and turn limits. |
| `[hmmd_mmwave]` | Optional Waveshare HMMD UART presence sensor. |
| `[motion]` | Native neck mapping, animation assets, expression actions, and serial/PCA9685 servo output. |
| `[vision]` | OpenCV YuNet camera tracking parameters. |
| `[discovery]` | mDNS/BLE advertisement and binding discovery. |

## Runtime State

Runtime-owned state lives under the configured runtime directory, commonly:

```text
run/embedded-state.sqlite3
run/direct-responses/
run/audio-debug/
```

The config file should not be used as a database. Server/frontend setting
updates use embedded gRPC settings APIs and persist runtime-owned state through
SQLite where appropriate.

## Restart Boundaries

Many policy values can be updated live through settings. Restart is still
expected for changes that rebuild core resources:

- gRPC bind address and port
- identity keypair path
- module implementation choices
- model file paths that require recreating sherpa-onnx instances
- YuNet model/camera settings that require recreating the face tracker
- audio backend/device choices that require reopening hardware
- runtime directory layout

Set `discovery.grpc_port` to use another local port when `50051` is occupied:

```toml
[discovery]
grpc_port = 50052
```

The default remains `50051` for older configurations. Values must be integers
from 1 to 65535; `0` is rejected because dynamically assigned ports are not
supported. The gRPC listener and mDNS/BLE advertisements use the same port.
Choose a port that is also free of optional services such as vision debug.

Settings API updates persist the new port and return `requires_restart=true`.
The running listener and discovery advertisements keep the old port until the
embedded process restarts. If the server uses an explicit Embedded Channel
endpoint, update that endpoint to match; discovery-based channels use the new
advertised port. The server's separate audio ingress port is unchanged.

## Local Development

Local development can skip full binding when explicitly configured. Use that
only for a server and embedded process running on the same trusted machine.
When `dev.skip_binding = true`, embedded gRPC listens on loopback only and
`dev.server_endpoint` must also resolve to loopback. Dev mode is process-local,
does not replace a real persisted binding, and refuses to start over an existing
production binding or pending handoff.

The gRPC Settings API cannot change `dev.*`, `identity.device_id`,
`identity.keypair_path`, or `discovery.require_physical_confirm`; the friendly
`identity.device_name` remains editable. Change protected fields locally and
restart. Production devices should keep `dev.skip_binding = false` and use the
authenticated binding flow.

## Physical Binding Confirmation

With the default `discovery.require_physical_confirm = true`, a signed Bind
request is accepted only after local confirmation of that server's public-key
fingerprint. This prevents an arbitrary LAN client from binding first with its
own self-signed identity.

1. Initiate binding once. The server and embedded logs each print the same
   64-character SHA-256 server-key fingerprint; compare them before proceeding.
2. On the embedded device, write only that lowercase fingerprint to
   `run/bind-confirmation` and restrict the file to the device account:

   ```bash
   printf '%s\n' '<server-public-key-sha256>' > run/bind-confirmation
   chmod 600 run/bind-confirmation
   ```

3. Retry Bind within five minutes. The device accepts only a regular,
   non-symlink, non-group/world-writable file and consumes it after a successful
   bind.

The confirmation is deliberately local and one-shot. A future GPIO/button
integration can arm the same binding gate without reopening a network RPC.
Setting `require_physical_confirm = false` restores signature-only TOFU and
should be limited to explicitly controlled development environments.

`max_bind_attempts` and `lockout_duration_sec` remain parse-compatible with
older configuration files, but anonymous Bind failures no longer activate a
device-global lockout: such a lock can be renewed remotely and would let any LAN
client deny a legitimate, physically confirmed bind. Source-scoped transport
rate limiting remains future hardening work.

## Raspberry Pi BlueZ Checks

`[modules].discovery = "mdns"` is the normal backend. In that mode mDNS is the
primary advertisement, while `[discovery].ble_provision_enabled = true` starts a
short-range auxiliary BLE provisioning beacon and GATT provisioning service.

The BLE service UUID is `3d4d5f9a-d0b9-4a7f-9f47-9d6cc7b5b4f1`.

| Characteristic | UUID | Direction | Purpose |
| --- | --- | --- | --- |
| Network status | `3d4d5f9a-d0b9-4a7f-9f47-9d6cc7b5b4f2` | read | JSON status: `idle`, `applying`, `connected`, or `failed`. |
| Network config | `3d4d5f9a-d0b9-4a7f-9f47-9d6cc7b5b4f3` | write | JSON Wi-Fi credentials. |

Network config writes accept:

```json
{
  "ssid": "Home WiFi",
  "password": "wpa2-passphrase",
  "interface": "wlan0"
}
```

The password is not stored in `embedded.toml`; the embedded process invokes
NetworkManager through `nmcli`, letting the OS own the network profile. Hidden
SSID provisioning is intentionally rejected in the fast path for now.

On Raspberry Pi, BLE provisioning depends on Linux BlueZ and the system
Bluetooth adapter. If the log reports a BlueZ startup or advertisement failure,
check the board before changing application code:

```bash
sudo apt update
sudo apt install -y bluez rfkill
sudo systemctl enable --now bluetooth
systemctl status bluetooth --no-pager
rfkill list bluetooth
sudo rfkill unblock bluetooth
bluetoothctl show
```

Expected signs:

- `bluetooth.service` is active.
- `rfkill` does not show the controller as blocked.
- `bluetoothctl show` prints a controller and `Powered: yes`.

If session creation fails, `bluetoothd` or D-Bus is not available to the
process. If no adapter is found, the kernel did not expose the Bluetooth
controller or it is disabled by overlay/firmware settings. If advertisement
registration fails, confirm the adapter supports LE advertising; older BlueZ
builds may also need `bluetoothd` started with experimental features enabled.

For hardware bring-up where BLE is not needed yet, keep mDNS enabled and set:

```toml
[discovery]
ble_provision_enabled = false
```
