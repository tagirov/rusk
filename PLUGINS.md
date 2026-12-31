# Plugins

## `keywords`

Built in. A task whose text starts with one of the words of `keywords`
(`TEMP INFO FIXME WIP PLAN TODO` unless the config says otherwise) has that
word painted in the list.

- What counts as a match, and how to change the list and the color:
  [CONFIG.md](CONFIG.md#keywords).
- `keywords =` with no value in the config turns it off.
- It is a Cargo feature of the same name, on by default:
  `cargo build --no-default-features --features …` leaves it out.
