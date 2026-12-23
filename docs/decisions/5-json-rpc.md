# 5. The messages are JSON-RPC 2.0

Status: decided by Oladayo on 23 December 2026. Accepted with the pull request that added this record. Not a trial: we compared by reading, and built it in `crates/kea-protocol`.

## Question

Kea's JSON messages had a form of their own: `ask` with a number, `tell`, `refused`. Is there a standard that does the same, and what does Kea still need of its own?

## What we looked at

| Reference | Answer | Why |
| --- | --- | --- |
| [JSON-RPC 2.0](https://www.jsonrpc.org/specification) | **Adapt** | A request with one answer, an error, and a message without an answer: Kea already had these three. It is short, does not care how the bytes travel, can be read by eye, and has libraries in many languages. We leave out a few things, see below. |
| Protobuf | **Differ** | Each client needs generated code, and nobody can read a message by eye without its schema. The large content, what programs write, is raw bytes in Kea anyway. |
| gRPC | **Differ** | The same, and it brings HTTP/2 and a large runtime. In Rust that is an async one, which the worker must not have. |
| A Rust library for JSON-RPC | **Differ** | See the last point of the decision. |

## Decision

A message frame holds one JSON-RPC 2.0 object, on both links: server to worker now, client to server later. The reference is [`docs/protocol.md`](../protocol.md#messages).

**What stays Kea's own**, because JSON-RPC says nothing about it:

- The frames, with a length and a kind. So a message and the raw bytes of a terminal share one connection, and one bad message does not break it.
- Output, input, and state as binary frames. As JSON they would be larger and slower, and they are most of the traffic.
- The places, the time of output, and the rules for versions.

**What we decided on the way:**

1. **The hello keeps its own frame and form.** It is no request: both sides send one, and nobody answers. It must be readable for ever, so it should not depend on the form of the messages.
2. **A `become` that works has no response.** The connection ends instead, and the next hello confirms it. In trial 4 the connection also ended with the `exec`. An answer from the new binary would need the old connection and the old version, and `become` must work between versions that do not fit.
3. **An `id` is a whole number.** A string or null is refused. Only Kea's server asks on this link. A string would need a limit of its own, and could end up in a log. The link to clients should take strings too: that is for its pull request.
4. **Fields go by name, never by position**, because unknown fields must be safe to skip.
5. **No batches.** A frame already holds one message, and several fit in one write. An array gets one error.
6. **An error goes by its `code`.** The four standard ones where they fit, and Kea's own from 1. The name is in `data`, for a person.
7. **Method names have no prefix on this link**: it has one subject. A link with several groups uses `group.name`, as in `commands.list`.
8. **The envelope is our own**, about 200 lines with `serde`, which we had already. `jsonrpsee-types` has only the types, brings `http` and `thiserror`, and Kea's rules (one number type, no positions, errors that repeat no value) would still be ours to write. `jsonrpc-core` had its last release in 2021 and brings `futures-util`. `lsp-server` has no async runtime, but brings threads with channels and the framing of the Language Server Protocol.

## What it costs

- 9 to 29 more bytes for each message, in the saved ones. Keys and output are not messages, so this does not matter.
- A result does not say what it is: the reader must remember what it asked.
- A request that lost its `id` is a notification, and is skipped without a word. Before, it was refused.
- Kea takes less than the standard allows (points 3, 4, and 5), and leaves out one response (point 2). A general JSON-RPC client library must be set up for that, and needs a small layer for Kea's frames.
- `become` and the error are frozen, now with their JSON-RPC envelope. If Kea ever leaves JSON-RPC, these two stay as they are.

## Not checked

- A JSON-RPC library in another language against these messages.
- The link to a client: its methods come with the server's pull requests.
