# Plugins

## `keywords`

Built in. A task whose text starts with one of the words of `keywords`
(`TEMP INFO FIXME WIP PLAN TODO` unless the config says otherwise) has that
word painted in the list, and is put first by the flag of that word:

```bash
rusk list --todo        # the tasks that start with TODO first, then the others
rusk list --todo -o     # only those
```

- What counts as a match, which keywords have a flag, and how to change the list and
  the color: [CONFIG.md](CONFIG.md#keywords).
- `keywords =` with no value in the config turns it off.
- It is a Cargo feature of the same name, on by default:
  `cargo build --no-default-features --features …` leaves it out.
