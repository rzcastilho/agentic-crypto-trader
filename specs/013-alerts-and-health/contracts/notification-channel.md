# Contract: Notification Channel (trait, wire format, content)

## Rust seam (`crates/actrader/src/notify/channel.rs`)

```rust
pub type ChannelFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Accepted, SendFailure>> + Send + 'a>>;

pub trait NotificationChannel: Send + Sync {
    /// One attempt. Never retries internally; never reads the response body into a record.
    fn send(&self, message: &OutboundMessage, timeout: Duration) -> ChannelFuture<'_>;
}

pub enum SendFailure { CouldNotConnect, TimedOut, Refused { http: u16 }, RateLimited }
```

Implementations: `WebhookChannel` (production), `FakeChannel` (tests: scripted outcomes,
captured messages, optional delay). No other module calls `reqwest` for notifications.

## Destination

- Read from `secrets.toml` key `notification_destination`, else env
  `ACTRADER_NOTIFICATION_DESTINATION`; at Instance start and at each test send. Never from
  dashboard, CLI flag, or config file. Never written by the product.
- Must start with `https://`; otherwise channel = "not configured: destination must start with
  https:// (edit `notification_destination` in <secrets file>)".
- Held as `SecretString`; shown only as `configured (…abcd)`.

## Wire

```
POST <destination>
Content-Type: application/json
{"text":"<message>","content":"<message>"}
```

TLS via rustls (webpki roots). Redirects not followed. Timeout 10 s (test: 4 s). 2xx =
"accepted by the destination". 429 → `RateLimited`; other non-2xx → `Refused{http}`; connect/DNS/TLS
error → `CouldNotConnect`; deadline → `TimedOut`. Plain reasons shown: "could not connect",
"timed out", "refused by the destination (HTTP <code>)", "rate-limited by the destination".

## Message format (plain text, ≤ 2,000 chars)

```
[‼ Action required] Approval pending — <system description>
Instance: <name> · <paper|live> · <PAIR>
Time: 2026-12-30 10:00:05 UTC
Proposal: buy 0.0123 BTC/USDT, entry 42 100.00, stop 41 500.00, max loss 7.38 USDT
Open: <base>/approval/<request id>
(Approve or reject only in the dashboard.)
```

Variants: `[Reminder]` prefix for reminders; `[Recovered]` with "cleared after <duration>" for
recovery; channel-recovery states outage start, duration, delayed/withdrawn/not-delivered
counts; `[TEST]` message has no Instance data; combined message lists headlines of the excess
alerts; paper Instances are labelled `paper`. Over 2,000 chars → truncated with
"… see dashboard: <link>".

## Allowed / forbidden content

Allowed only: severity, type, system description, Instance label (name, mode, pair), UTC time,
dashboard link, proposal summary (approval only).
Forbidden (guard-checked before every send): credentials, destination, session token, free
balance, total equity, allocation, order identifiers, agent/news/announcement text. A hit →
not sent, `notification_final{state: blocked}` + `content_guard_blocked` Warning naming the
field class only.

## Inbound

None. No reply, webhook callback, or response body is read or acted upon.
