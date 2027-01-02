# The CTGP mod library's unit tests (engine/mods/ctgp): make -C engine/mods/ctgp/tests run. They are the crate's own, and need no game profile and no host: the library
# sees the host only through engine/host/dm_mod.h's table, which ../src/host/tests.rs fills. Build output goes to build/ (not committed)
B = build
CARGO ?= cargo   # run in crates/, whose rust-toolchain.toml names the version
.DEFAULT_GOAL := run
run:
	cd ../../../../crates && $(CARGO) test --quiet --locked --manifest-path ../engine/mods/ctgp/Cargo.toml --target-dir "$(abspath $(B))/target"
clean:
	rm -rf $(B)
.PHONY: run clean
