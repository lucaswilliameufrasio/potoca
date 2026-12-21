# Potoca developer tasks. Every target runs locally; nothing here needs CI.

PREFIX ?= $(or $(CARGO_HOME),$(HOME)/.cargo)
BINDIR := $(PREFIX)/bin
GO_ENV := CGO_ENABLED=0 GOTOOLCHAIN=local

.PHONY: all build frontend install check fmt fmt-check lint test test-unit test-e2e go-check examples

all: build frontend

build:
	cargo build --release --locked

frontend:
	cd frontends/go && $(GO_ENV) go build -trimpath -o ../../target/release/potoca-go-frontend ./cmd/potoca-go-frontend

# Installs `potoca` and `potoca-go-frontend` side by side (the CLI looks for
# the frontend next to its own executable).
install:
	cargo install --path crates/potoca-cli --locked --root $(PREFIX)
	cd frontends/go && $(GO_ENV) go build -trimpath -o $(BINDIR)/potoca-go-frontend ./cmd/potoca-go-frontend

fmt:
	cargo fmt --all
	gofmt -w frontends/go examples

fmt-check:
	cargo fmt --all --check
	test -z "$$(gofmt -l frontends/go examples)"

lint:
	cargo clippy --all-targets --locked -- -D warnings

go-check:
	cd frontends/go && $(GO_ENV) go vet ./... && $(GO_ENV) go test ./...
	cd examples/tickets && $(GO_ENV) go vet ./... && $(GO_ENV) go build ./...

test-unit:
	cargo test --locked --workspace --exclude potoca-cli
	cargo test --locked -p potoca-cli --bins

# Needs Go, Java 11+ and TLC (`potoca tools install tlc`).
test-e2e:
	POTOCA_REQUIRE_E2E=1 cargo test --locked -p potoca-cli --test e2e

test: test-unit test-e2e

# Runs every contract of the case study. The buggy and racy variants are
# expected to be VIOLATED, so this checks the summary line, not the exit code.
examples: build
	-./target/release/potoca -C examples/tickets verify --conformance > target/examples.txt
	cat target/examples.txt
	grep -q '10 contract(s): 6 MODEL_CHECKED, 4 VIOLATED' target/examples.txt

check: fmt-check lint go-check test
