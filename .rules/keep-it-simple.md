# Keep it simple

**KISS is a rule, not a preference.** The simplest thing that works is the thing we ship.

## Words

- Name things the way a user would say them out loud. If a word needs a glossary to understand, it
  is the wrong word for a configuration file.
- Design vocabulary is allowed in the architecture, never in the interface. A user writes
  `[share]`, not `[aperture]`; the document can explain that a share is what the design calls an
  aperture, once, in a sentence.
- Prefer the word a competing product uses when it is plain: shared folder, disk, image, snapshot.

## Paths and defaults

- Write the obvious thing: `.`, `./src`, `~/project`. Expanding them once, at build, is cheaper
  than making a user type an absolute path.
- Resolve relative paths against the file that named them, never against the working directory:
  the same recipe must mean the same thing wherever it is run from.
- A default should be usable without being read: `/work`, `/data`, the project's own directory.

## Code

- One obvious way to do a thing. A second helper that does the same job is a bug waiting to
  disagree with the first.
- Prefer a small function with a clear name over a clever abstraction.
- Every error names what failed and what to do; nothing is swallowed because handling it was
  awkward.

## What this rule is against

- Invented vocabulary in configuration.
- Requiring an absolute path where a relative one is unambiguous.
- Abstractions justified by a future that has not arrived.