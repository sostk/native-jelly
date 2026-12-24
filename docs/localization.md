# Help translate PlxNative

PlxNative's interface is available in English, Spanish, Belarusian (official Cyrillic
orthography), Russian, Simplified Chinese, Traditional Chinese, Portuguese (Brazil) and Czech. Help improve a translation or contribute another language through a pull request
at https://github.com/GLinnik21/plx-native.

## Translate a message

Catalogs live in `locales/en`, `locales/es`, `locales/be`, `locales/ru`, `locales/zh-Hans`,
`locales/zh-Hant` (Taiwan usage), `locales/pt-BR` (which serves every Portuguese locale) and `locales/cs`,
split by UI area. English is the
source: each scoped, stable key has a `value`, translator `description`, and optional typed
`args`. The other languages contain the same keys with translated string or plural values.
The compiler combines each language's files; file names organize ownership, not message identity.

```json
{
  "library.results": {
    "value": {"one": "{count} result", "other": "{count} results"},
    "args": {"count": "i64"},
    "description": "Number of results above the library grid"
  }
}
```

Spanish would provide:

```json
{
  "library.results": {
    "one": "{count} resultado",
    "many": "{count} resultados",
    "other": "{count} resultados"
  }
}
```

Keep placeholder names unchanged, but reorder them to suit the language. Translate the complete
phrase. Never translate protocol identifiers, URLs, brand names or server-returned media titles.
Double braces (`{{` and `}}`) render literal braces. A placeholder accepts `str` or `i64`;
integers are formatted with the TV's regional settings. A plural message's `count` selects a
CLDR cardinal category for the UI language. Other arguments must appear in every form; count
may be omitted when the form spells it out. Belarusian, Russian and Czech need `one`, `few`, `many`, and `other`;
Spanish and Portuguese (Brazil) need `one`, `many`, and `other`; English needs `one` and `other`; Simplified and
Traditional Chinese have only `other`.

Use readable, natural wording. Belarusian switch labels use `Укл.` and `Выкл.`. Preserve the meaning of consent and privacy disclosures exactly.
Third-party license texts stay verbatim. Screenshots of the affected screen help reviewers assess
context and wrapping; do not include tokens, private server addresses or personal media data.

## Check and submit

Run `make check` to validate catalogs and run the host checks. Let it finish before starting
another build in the same checkout: its structure-gate tests temporarily modify source files. Every build rejects duplicate,
missing or unknown keys, invalid placeholders, and incomplete plural forms. The generated
accessors also make unknown message keys and wrong argument types compilation errors. Source
wording can change without renaming its key; change a key only when its meaning changes.

Some slots have a fixed width and line count, and a translation that overflows one ends in `…`.
Host tests measure each shipped language with the TV's own glyph widths and fail when such a line
would not fit. A character Inter lacks is measured in the bundled CJK fallback face that draws it,
so a Chinese character counts its full em. The covered slots are Settings row titles and subtitles, the sign-in failure
read-out, alert answer buttons, the player's More menu, Subtitles panel and subtitle-timing control,
the Library's TYPE menu, and the
collection page's meta line and season marks. When one of these tests fails, shorten
the wording; do not abbreviate it past readability.

Review the affected screens with the desktop simulator. `NJ_LOCALE=es`, `be`, `ru`, `zh-Hans`, `zh-Hant`, `pt-BR`, `cs`
or `en` selects a language for a simulator launch; `NJ_FORMAT_LOCALE=de-DE` exercises separate
regional formatting. `NJ_LOCALE=qps-ploc` expands and accents text to reveal cramped
layouts. These environment overrides do not operate in the shipping TV build.

Open a pull request describing which language and screens changed, and how you checked the
wording and layout. Translations ship with app releases; the app does not download language packs.
New translations and changes remain subject to language review.

## Adding a language

Add a catalog directory using its BCP-47 language tag, translating all source keys. This currently
also requires a code change: extend the compiler's locale list and plural requirements, the
runtime language and preference enums, the Settings choices, and tests. Select CLDR plural rules
for that language, add launcher metadata (`pkg/resources/<language>[/<Script>][/<REGION>]/appinfo.json`, one folder per subtag),
and verify every character in both bundled font faces.
The current renderer supports the shipped Latin and Cyrillic languages and Chinese.
Chinese characters come from the bundled CJK fallback collection (`appfont-cjk.ttc`, five
regional faces of Noto Sans CJK). The renderer does no shaping, so the regional glyph forms come
from which face opens, as Android selects faces of `NotoSansCJK-Regular.ttc` by language: the
Simplified Chinese interface opens the SC face, the Traditional Chinese interface the TC face (the
HK face when the television's UI region is Hong Kong or Macau), and every other interface language
keeps the Korean forms — upstream's choice for an LG submission, unchanged. Titles and overviews follow the
interface language too; Jellyfin's `OriginalLanguage` is a bare `zh` and names the work's original
language rather than the metadata's, so it cannot choose a form. Subtitles keep the Korean forms
for now (libass opens face 0); choosing a form from the subtitle track's language is separate
work.
Multi-line text breaks at spaces and beside CJK characters; closing punctuation such as `，。）`
never starts a line and opening punctuation never ends one. Chinese catalog text uses full-width
punctuation and no spaces between Chinese and numbers. Arabic/Hebrew and other scripts requiring
shaping or bidirectional layout need renderer work before being offered.

## Runtime behavior

Settings → Language defaults to the television's UI language. Explicit English, Spanish,
Belarusian, Russian, Simplified Chinese, Traditional Chinese, Portuguese (Brazil) and Czech choices apply the next time the
app starts, or at once through the restart prompt. The UI language stays fixed for the life of a
process: the running UI and Plex request language remain unchanged until the next start, and
playback is not interrupted. Once a choice that differs from the running language preference is
saved (System and an explicit English differ even when both show English), the page asks
*Restart to change the language?*; *Later* keeps it for the next start, and *Restart now* ends
the app cleanly and replaces the process with a fresh start of the same program (`execve` of
its own image, same pid, so the TV's application manager still sees one running app;
`platform/src/webos/restart.rs`). Settings cannot be opened during playback, so the prompt
never interrupts one. The macOS simulator has no `/proc`, so it cannot restart in place:
*Restart now* exits there. The contribution action displays this guide's URL and QR code for opening
on another device.

At boot, the native Settings Service supplies `localeInfo.locales.UI`, `locales.FMT` and `clock`.
UI resolution is saved override, TV UI language, process locale, then English. Unsupported UI
languages use English. Chinese resolves by script: `Hans` is Simplified and `Hant` Traditional; `zh`
without a script is Traditional in TW, HK and MO and Simplified elsewhere. Missing formatting settings use the resolved UI language's regional
default. Numeric Gregorian dates and numbers use the formatting locale; playback clocks remain
durations. Locale data and catalogs are bundled, so translating the UI requires no network.

Whole lists shown by name whose order carries no meaning — the playlists, the audio and subtitle
language pickers, the subtitle download languages and the subtitle menu's other languages — follow
the UI language's collation (`i18n::sort_by_name`): CLDR's order for that language through the
television's own ICU (`libicui18n`, present on every supported firmware), with numbers compared by
value and case and accents ignored. Where no ICU loads, names compare case-insensitively by code
point. The library's genre and tag lists are grouped by index letter first. Paged lists (library
grids, the alphabet rail), ranked lists (search), arranged lists (playlist entries, cast, tracks)
keep their own order.

The index letters of the genre and tag lists (`docs/ux-scenario.md` §5.4) are Latin in every UI
language, and the UI language decides how a name is romanized (`Language::romanization`). Russian and
Belarusian have a rule of their own, ICU's BGN/PCGN one; a letter it does not know, and every name
under the other languages, takes the general rule, the one a Jellyfin server applies to sort names.
These initials differ:

| Initial | Russian UI | Belarusian UI | Any other UI |
|---|---|---|---|
| Х | K | K | H |
| Ц | T | T | C |
| Е, Ё | Y | Y | E |
| Й | Y | Y (J on ICU 57 and older) | J |
| Ю | Y | Y | U |
| Я | Y | Y | A |
| Г | G | H | G |
| Ў | U | W (U on ICU 57 and older) | U |

Chinese names take their pinyin letter in every UI language: ICU has no Cantonese or Taiwanese rule.
Within a letter the UI language's collation orders the names, so К comes before Х under K; Chinese
names follow in pinyin order. A television whose ICU lacks the language's own rule uses the general
one for everything.

Requests to the Jellyfin server do not carry the UI language: the server returns its metadata in the
language it stored it in. This preference does not change media audio/subtitle selection or library
sorting. Launcher metadata follows webOS's system language independently of the app override. Its
Chinese descriptions live in `pkg/resources/zh/Hans/CN/`, `zh/Hant/TW/` and `zh/Hant/HK/`
(`docs/distribution.md` §12.2).

Controlled record/replay runs use the captured session's language preference; System resolves to
English and regional formatting is pinned to en-US/24-hour in both modes. They do not read live
TV settings or simulator language environment variables. Use ordinary simulator launches for
language screenshots.

## Verification of the initial implementation

On 2026-09-27, the host suite, shipping-feature type check, ARM build, ELF audit and supported
firmware loader matrix passed. Simulator captures covered English, Spanish, Belarusian and the
expanded pseudo-locale across browsing, detail, search, sign-in, language settings, privacy,
contribution and consent screens. In that initial version, long consent actions reflowed and
disclosures remained scrollable at the standard body size. The later design correction uses
concise answer verbs in one measured row and allocates more space to the disclosure.

The installed native debug app on the webOS 4.5 television successfully queried the Settings
Service. Remote-driven language selection remained unchanged during the running session and
persisted across relaunches into Belarusian and Spanish, independently of the TV formatting
locale. Native captures verified Cyrillic text, abbreviated switch values, complete consent
questions, disclosure scrolling and the contribution page. The QR code decoded to the guide URL.
The device preference was restored to System default afterward.

These checks cover localization and UI behavior. They do not replace decoder/playback tests,
and a Plex server may still return metadata in its own stored language.
