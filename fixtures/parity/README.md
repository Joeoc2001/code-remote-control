Recorded from the TypeScript implementation at the commit before its removal, by wrapping the exported functions and
running the whole TypeScript test suite. Each line is one distinct call: its input and what it returned or threw.

`forge.jsonl` also holds the HTTP exchanges each forge call made, so the Rust forges are replayed against the same tape.
All data is synthetic.
