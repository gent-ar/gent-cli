# Long prompts and text attachments

## Inline prompts

`gent_types::MAX_PROMPT_BYTES` (1,048,576 UTF-8 bytes) is the one bound on prompt text. Every
prompt path (send, queue, steer, goal, restore, IPC and relay) is admitted by the ledger, which
refuses a longer prompt with

`{"type":"error","body":{"code":"promptTooLarge","message":"the prompt is larger than the 1048576 bytes Gentd accepts inline; send long text as an attachment"}}`

and saves nothing. The error frame has no extra fields; the limit is in the message. Match the
code, never the text.

An accepted prompt is stored, transcribed and paged whole: `transcript_text_limit` gives
`UserMessage` events the prompt bound and every other kind `MAX_TRANSCRIPT_TEXT_BYTES`.

Fresh-session history (switch, recovery, Claurst) never drops or truncates the current prompt.
`fresh_input_limit` gives history `MAX_FRESH_CONTEXT_INPUT_BYTES` next to the prompt, capped at
the prompt bound; history that does not fit is omitted with the explicit marker, and only the
bare prompt is sent when even the framing does not fit.

## Pages

Transcript, turn-follow, projection and content pages are bounded by count and by
`MAX_PAGE_BYTES` (4 MiB) of item text. A page always holds at least one item; when the byte
budget ends a page early, its next cursor is set exactly as for a count-limited page. Clients
must follow the cursor, never infer the end from a short page.

## Text attachments

A text attachment is inlined in the model input while the prompt plus attachments stay within
the input budget: `MAX_PROMPT_BYTES - MAX_FRESH_CONTEXT_INPUT_BYTES` for Claude and Codex, half
the local context's history budget for Claurst. A larger one is written to
`<workspace>/.gent/attachments/<sha256 prefix>/<sanitized name>` (with `<workspace>/.gent/.gitignore`
ignoring everything) and the model is told that path and to read it from the file. The workspace
is readable by every provider in every mode and containment, so reading it needs no permission.

Codex app-server refuses a `turn/start` whose text items exceed 1,048,576 characters in total
(`input_error_code: input_too_large`, probed on 0.170.0); the input budget keeps the
attachments' share below it.

## Local model context

A Claurst prompt larger than the local context's history budget ends its turn before any ACP
session starts, with a `providerContextLimit` failure notice.
