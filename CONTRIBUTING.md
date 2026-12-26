# Contributing guide

Thank you for investing your time in contributing to I/O JMAP.

Whether you are a human or an AI agent, read these in order before touching the code:

1. the [Pimalaya README](https://github.com/pimalaya) for what the project is and how its repositories stack;
2. the [Pimalaya CONTRIBUTING](https://github.com/pimalaya/.github/blob/master/CONTRIBUTING.md) guide, which chains to the shared architecture and guidelines;
3. the inline header documentation, starting with src/lib.rs: it is the architecture document of this crate;
4. the [cairn/](./cairn) folder for the development history and living plans (the Cairn convention: spec/, changes/, log/).

Everything below documents only what differs from the Pimalaya standards.

## Cairn

This repository follows [Cairn](https://github.com/pimalaya/cairn): a living spec, reviewable change proposals and a dated log, kept next to the code. Non-trivial work starts with a change folder under cairn/changes, and nothing behavioural is done until its delta is folded into cairn/spec and an entry is appended to cairn/log. The activation stanza is [AGENTS.md](./AGENTS.md).

## Live provider tests

Next to the in-memory unit tests, two ignored integration tests exercise the full coroutine flow against real JMAP servers.

The Stalwart test runs against a local instance: bootstrap it with tests/stalwart.sh (provisions the pimalaya.org domain and a test user on port 8080), then run:

```sh
cargo test --test stalwart -- --include-ignored
```

The Fastmail test runs over HTTPS against a real account and requires two environment variables, FASTMAIL_EMAIL and FASTMAIL_API_TOKEN (the full Authorization header value, Bearer included):

```sh
FASTMAIL_API_TOKEN="Bearer <token>" FASTMAIL_EMAIL="user@fastmail.com" cargo test --test fastmail -- --include-ignored
```

Both flows create a test mailbox, import an email, exercise query/get/set/thread, and clean everything up on success.

The binding to io-pim has its own flows on the same two servers, one for the mail, one for the contacts and one for the calendars, FASTMAIL_API_TOKEN being the token alone here. The contacts of Fastmail need a token whose scopes include `urn:ietf:params:jmap:contacts`, its calendars `urn:ietf:params:jmap:calendars`, and each is skipped without it:

```sh
cargo test --features pim,vcard,ical --test pim stalwart -- --ignored
FASTMAIL_API_TOKEN="<token>" FASTMAIL_EMAIL="user@fastmail.com" cargo test --features pim,vcard,ical --test pim fastmail -- --ignored
```

To run beside another server on port 8080, give tests/stalwart.sh a `STALWART_NAME` and a `STALWART_PORT`, and the pim tests the matching `STALWART_URL`.
