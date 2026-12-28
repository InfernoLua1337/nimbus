# Nimbus Server (`rc-jam-server`)

Standalone, Linux-ready WebSocket hub for **Friends Live Presence** and **Nimbus Jam Rooms**.

- Pure in-RAM state (zero database, zero disk writes)
- Zero Windows-only dependencies
- Endpoints:
  - `GET /ws` — WebSocket hub (JSON frames, 64 KiB max message size)
  - `GET /health` — JSON health & live metrics

## Environment Variables

| Variable | Default | Description |
| --- | --- | --- |
| `NIMBUS_SERVER_BIND` | `0.0.0.0:8787` | Socket address to bind (`host:port`) |
| `RUST_LOG` | `rc_jam_server=info` | Tracing filter (e.g. `rc_jam_server=debug`) |

## Build for Linux

Standard release build on a Linux host:

```bash
cargo build --release -p rc-jam-server
```

Binary output: `target/release/rc-jam-server`.

Optional static `musl` binary (portable across Linux distros):

```bash
rustup target add x86_64-unknown-linux-musl
cargo build --release --target x86_64-unknown-linux-musl -p rc-jam-server
```

## Health Check

```bash
curl -fsS http://127.0.0.1:8787/health
```

Example response:

```json
{
  "status": "ok",
  "service": "nimbus-server",
  "connections": 12,
  "online_users": 11,
  "active_rooms": 3,
  "uptime_secs": 4821
}
```

## Reverse Proxy (`wss://`)

### Caddy (automatic HTTPS + WebSockets)

```caddyfile
jam.example.com {
    reverse_proxy 127.0.0.1:8787
}
```

### Nginx

```nginx
server {
    listen 443 ssl http2;
    server_name jam.example.com;

    ssl_certificate     /etc/letsencrypt/live/jam.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/jam.example.com/privkey.pem;

    location /ws {
        proxy_pass http://127.0.0.1:8787/ws;
        proxy_http_version 1.1;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection "upgrade";
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_read_timeout 3600s;
        proxy_send_timeout 3600s;
    }

    location /health {
        proxy_pass http://127.0.0.1:8787/health;
        proxy_set_header Host $host;
    }
}
```

## `systemd` Unit

Install the binary to `/usr/local/bin/rc-jam-server` and create `/etc/systemd/system/nimbus-server.service`:

```ini
[Unit]
Description=Nimbus Server (Friends Live Presence & Jam Rooms)
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=nimbus
Group=nimbus
Environment=NIMBUS_SERVER_BIND=127.0.0.1:8787
Environment=RUST_LOG=rc_jam_server=info
ExecStart=/usr/local/bin/rc-jam-server
Restart=always
RestartSec=2
LimitNOFILE=65536
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true

[Install]
WantedBy=multi-user.target
```

Enable and start:

```bash
sudo useradd --system --no-create-home --shell /usr/sbin/nologin nimbus
sudo systemctl daemon-reload
sudo systemctl enable --now nimbus-server
sudo systemctl status nimbus-server
```
