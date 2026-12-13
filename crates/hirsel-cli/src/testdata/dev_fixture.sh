#!/bin/sh
set -eu
libraries="$1"; testdata="$2"; workspace="$3"
for package in runner store claim_rule; do
    mkdir -p "$workspace/$package"
    for file in "$libraries/programs/$package"/hirsel.hcfg "$libraries/programs/$package"/*.hirsel; do
        cp -L "$file" "$workspace/$package/"
    done
done
# The runner manifest's test sources outside its root: a build checks they exist.
mkdir -p "$workspace/runner/tests" "$workspace/runner/observe" "$workspace/runner/fixtures" "$workspace/runner/refusals"
cp -L "$libraries/programs/runner/tests/"*.hirsel "$workspace/runner/tests/"
cp -L "$libraries/programs/runner/observe"/*.hirsel "$workspace/runner/observe/"
cp -RL "$libraries/programs/runner/fixtures/." "$workspace/runner/fixtures/"
cp -L "$libraries/programs/runner/refusals/"*.hirsel "$workspace/runner/refusals/"
mkdir -p "$workspace/store/refusals"
cp -L "$libraries/programs/store/refusals/"*.hirsel "$workspace/store/refusals/"
cp -L "$testdata/dev_place.hirsel" "$workspace/runner/"
printf 'pkg_v1.Workspace(members: ["runner", "store", "claim_rule"])\n' > "$workspace/hirsel.hcfg"
# The library root the dev child is given: core and std from LIBRARIES, and
# the members as its programs, so the runner is the toolchain's (launch.md,
# "Private prefix") and the build gets the place bit.
mkdir -p "$workspace/libraries/programs"
ln -s "$libraries/core" "$workspace/libraries/core"
ln -s "$libraries/std" "$workspace/libraries/std"
ln -s ../../runner "$workspace/libraries/programs/runner"
ln -s ../../store "$workspace/libraries/programs/store"
ln -s ../../claim_rule "$workspace/libraries/programs/claim_rule"
# The copies keep the inputs' read-only mode under remote execution: replace
# the manifest rather than write through it.
manifest="$workspace/runner/hirsel.hcfg"
sed '/^    sources: \[$/a\
        ("dev_place.hirsel", "runner"),
/^pkg_v1.Package($/a\
    program: Some(Program(module: Some("runner"), function: Some("dev_fixture"), exports: Some([("replay", Export(role: Replay, module: Some("runner"), function: "dev_fixture_replay"))]))),
' "$manifest" > "$manifest.new"
mv "$manifest.new" "$manifest"
chmod -R u+w "$workspace"
