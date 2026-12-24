# Several servers

What the app does when its server registry (`rust-modules/src/catalog/servers.rs`) holds more than
one server. A sign-in gives one Jellyfin server. A second one enters only through the developer
trigger `nativejelly-servers`, and only at the primary's origin: an extra elsewhere gets no
Jellyfin seat (`app/boot.rs`), so nothing is sent to it.

## Stand-ins

**Anonymisation — read this before adding an example anywhere in the repo.** Addresses, ports,
tokens, machine identifiers, user names and library names of a real server are recorded nowhere in
this repository, fixtures, doc comments, commit messages and PR bodies included: this repository is
public, and a server somebody shared is not ours to publish. These are the stand-ins to use:

| real thing | stand-in |
|---|---|
| owner's user name | `friend` |
| server / machine name | `nas-home` |
| their library name | `Film Club` |
| their port | `31234` |
| their LAN address | `10.9.9.7` (RFC1918, as the real one is) |
| any public address | `203.0.113.9` / `198.51.100.7` (TEST-NET-3 / TEST-NET-2) |
| a machine identifier | `aaaabbbb…` runs, never a real 40-hex id |

Several are deliberately the **same character length** as what they replaced, because the owned
Home's tests (`screens/home/tests.rs`) assert text widths against them. The live values live only in the gitignored
`tests/manifest.local.json` and `src/config.local.h`, which is the whole reason those files are
gitignored.

## 1. Identity is per server

Item and library keys are small integers that start over on every server, so two servers both
have a library `1` and overlapping ratingKeys. That is the normal case. Anything that stores an
item and looks it up later keeps the `ServerId` beside the key and compares both
(`catalog::same_item`). Every fetch and write goes to the server the item came from, through
`client_for(sid)` captured where the worker is spawned; a worker never reads "the current server".

The one identity that joins copies of a title across servers is its `guid`. A title may carry
another name on another server, so nothing joins by title and year.

## 2. What the session holds

`Session::server` is the primary, the address the app boots against. `Session::sources` records
every server beside it, each with its own address and token: each server is a separate authority.
A server's facts in the registry (its name, its owner's handle, whether it is owned) come from
that record and from the name the server gives itself.

## 3. Merging

Nothing aggregates on the server side; the app merges.

- **Home** puts one Continue Watching deck first, merged by when each title was last watched, then
  every other shelf source by source in roster order (`catalog_fetch.rs`, `merge`).
- **Search** asks every server and merges each shelf round robin, favourite libraries first
  (`search.rs`, `merge`).
- **A person's page** concatenates the servers' films and shows and deduplicates nothing: a
  visible duplicate is honest, a wrong merge hides a film.
- **The Library** addresses a section by (source, section). Its Sources panel lists every granted
  library under its server, with the owner's handle where there is one.
- **Also available** on a title page lists the other servers' copies of the same `guid`. Choosing
  one navigates to that copy rather than swapping the file under the page: a resume position is
  about a file on one host (`screens/alt_sources.rs`).

## 4. Watch state follows the title

Each server keeps its own watched flag and resume position. Marking a title watched or unwatched
is a statement about the title, so it is repeated on every server that holds the same `guid`
(`viewstate.rs`). No resume position is copied between servers. Marking unwatched clears the
other copies' positions too. Removing from Continue Watching stays on the one server.

## 5. Home selection, per profile

A library is granted (the server offers it), pinned (the profile shows it on Home) or not, and
reachable or not. Only pinning is a setting. `Session::home_pins` holds it per profile and
records both the libraries turned on and those turned off, so one that arrives later takes its
default rather than reading as turned off. `catalog/pins.rs` has the rules: the household's
libraries start pinned, another owner's only where the household has none of that type, and the
last pinned one cannot be turned off. A stored answer reaches Home before that server's sections
have loaded.
