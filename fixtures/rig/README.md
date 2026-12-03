# Rig fixtures

Three files the HTML compiler (`experience-compile`, through the full
publisher) made from the small Experiences under `source/`, for
`artboard_commands_rig_tests.rs`: a rig built by command must draw as the
same rig loaded from these files.

- `bones.riv` from `source/bones`: the owl of the Skill's bones example
  without its timeline. Four bones hold the body, the head and the two
  wing parts; each held part sits under a copy of its bone's chain.
- `skin.riv` from `source/skin`: the owl whose wing is one path bent over
  the shoulder and the elbow, with weights the compiler solved.
- `constraints.riv` from `source/constraints`: six bones on a base, each
  with one of the constraints other than IK (distance, rotation,
  translation, scale, transform, follow path) aiming at a shape of its own.

No source has a timeline, so the files hold no animation and the rigged
drawing is all components.

They were published at nuxie-dev `da3849b5e646fdd3025df515e1354deccad53207`
with this repository at `075d4133f1b622a63ee03e33fcf64de28df54fb9` (the
constraints file with this branch's test-only changes, which the publisher
does not compile). From the nuxie-dev root, for each of `bones`, `skin` and
`constraints`:

```sh
bash tools/nuxie-editor/scripts/bazel.sh run -p experience-editor-bridge \
  --example publish_folder -- \
  "$PWD/third_party/nuxie-runtime/fixtures/rig/source/<name>" "<empty output dir>"
```

then copy `screen.riv` from the output directory to `<name>.riv` here.

SHA-256:

- `bones.riv`: `e8e3c0b358ed28390c37c32cb18d4e9774fa729e3f65b8b549f56a6cd34da35e`
- `skin.riv`: `3de0d8c27cde7d4063a04368e4b66da86b1db1187746172a334dd8ff97c82cd0`
- `constraints.riv`: `e5c074bd27d0da035fab5b29d55192f691f97f88bfe9d4f88f79d8c458d834f2`
