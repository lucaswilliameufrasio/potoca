# Potoca developer tasks. Every target runs locally; nothing here needs CI.

PREFIX ?= $(or $(CARGO_HOME),$(HOME)/.cargo)
BINDIR := $(PREFIX)/bin
GO_ENV := CGO_ENABLED=0 GOTOOLCHAIN=local

.PHONY: all build frontend rust-frontend install install-rust-frontend check fmt fmt-check lint test test-unit test-e2e go-check rust-examples examples examples-tickets examples-subset third-party-notices third-party-notices-check dist smoke-dist

all: build frontend rust-frontend

build:
	cargo build --release --locked

frontend:
	cd frontends/go && $(GO_ENV) go build -trimpath -o ../../target/release/potoca-go-frontend ./cmd/potoca-go-frontend

# Nightly stays in frontends/rust/rust-toolchain.toml. The workspace build
# above does not need it.
RUST_TOOLCHAIN := frontends/rust/rust-toolchain.toml
RUST_NIGHTLY := $(shell sed -n 's/^channel = "\(.*\)"/\1/p' $(RUST_TOOLCHAIN))

rust-frontend:
	test -n "$(RUST_NIGHTLY)"
	cd frontends/rust && cargo +$(RUST_NIGHTLY) build --locked
	mkdir -p target/release target/debug
	cp frontends/rust/target/debug/potoca-rust-frontend target/release/potoca-rust-frontend
	cp frontends/rust/target/debug/potoca-rust-frontend target/debug/potoca-rust-frontend

# Installs `potoca` and `potoca-go-frontend` side by side (the CLI looks for
# the frontend next to its own executable).
install:
	cargo install --path crates/potoca-cli --locked --root $(PREFIX)
	cd frontends/go && $(GO_ENV) go build -trimpath -o $(BINDIR)/potoca-go-frontend ./cmd/potoca-go-frontend

# The Rust frontend links against the pinned nightly compiler, so it is built
# on the machine that uses it and is not part of the release archives.
install-rust-frontend: rust-frontend
	mkdir -p $(BINDIR)
	install -m 755 frontends/rust/target/debug/potoca-rust-frontend $(BINDIR)/potoca-rust-frontend

fmt:
	cargo fmt --all
	cargo fmt --manifest-path frontends/rust/Cargo.toml
	gofmt -w frontends/go examples

fmt-check:
	cargo fmt --all --check
	cargo fmt --manifest-path frontends/rust/Cargo.toml --check
	test -z "$$(gofmt -l frontends/go examples)"

lint:
	cargo clippy --all-targets --locked -- -D warnings
	test -n "$(RUST_NIGHTLY)"
	cd frontends/rust && cargo +$(RUST_NIGHTLY) clippy --locked --all-targets -- -D warnings

go-check:
	cd frontends/go && $(GO_ENV) go vet ./... && $(GO_ENV) go test ./...
	cd examples/tickets && $(GO_ENV) go vet ./... && $(GO_ENV) go build ./...
	cd examples/subset && $(GO_ENV) go vet ./... && $(GO_ENV) go build ./...

# The Rust case study is a standalone crate (not part of the workspace).
rust-examples:
	cd examples/tickets-rust && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test

test-unit:
	cargo test --locked --workspace --exclude potoca-cli
	cargo test --locked -p potoca-cli --bins --test schemas

# Needs Go, Java 11+ and TLC (`potoca tools install tlc`).
test-e2e:
	POTOCA_REQUIRE_E2E=1 cargo test --locked -p potoca-cli --test e2e

test: test-unit test-e2e

# Runs every contract of the case study and of the Go subset examples. The
# buggy and racy variants are expected to be VIOLATED, so this checks the
# summary line, not the exit code. `make -j2 examples` runs both at once.
examples: examples-tickets examples-subset

examples-tickets: build frontend rust-frontend
	-./target/release/potoca -C examples/tickets verify --exec --conformance > target/examples.txt
	cat target/examples.txt
	grep -q '10 contract(s): 5 MODEL_CHECKED, 5 VIOLATED' target/examples.txt
	-./target/release/potoca -C examples/tickets-rust verify --exec --conformance > target/examples-rust.txt
	cat target/examples-rust.txt
	grep -q '4 contract(s): 2 MODEL_CHECKED, 2 VIOLATED' target/examples-rust.txt

examples-subset: build frontend
	-./target/release/potoca -C examples/subset verify --exec --conformance > target/examples-subset.txt
	cat target/examples-subset.txt
	grep -q '31 contract(s): 9 MODEL_CHECKED, 11 BOUNDED_VERIFIED, 11 VIOLATED' target/examples-subset.txt

check: fmt-check lint go-check rust-examples test

# Regenerates THIRD_PARTY_NOTICES.txt (requires cargo-about).
third-party-notices:
	chmod +x scripts/assemble-third-party-notices.sh
	./scripts/assemble-third-party-notices.sh

# Fails when the committed notices file is out of date.
third-party-notices-check: third-party-notices
	chmod +x scripts/check-go-third-party-notices.sh
	./scripts/check-go-third-party-notices.sh
	git diff --exit-code -- THIRD_PARTY_NOTICES.txt

# Host release archive under dist/ (see scripts/dist.sh). Uses committed notices.
dist:
	chmod +x scripts/dist.sh
	./scripts/dist.sh

# Smoke-test a dist archive (needs Go, Java, TLC on PATH; default: latest dist/*.tar.gz).
smoke-dist:
	chmod +x scripts/smoke-dist.sh
	./scripts/smoke-dist.sh dist/potoca-*-*.tar.gz