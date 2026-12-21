# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project
uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- First version of Potoca: Rust CLI, Go frontend, typed IR, TLA+ generation,
  official TLC backend, YAML contracts with JSON Schemas, counterexamples in
  text, JSON and SARIF, replay on the real implementation, differential and
  mutation testing, contract weakening detection, built-in panic, overflow,
  deadlock, lock-leak and data-race checks, vacuity checks, and the
  ticket-platform case study. See [ROADMAP.md](ROADMAP.md) (V0.1).
- Values outside TLC's 32-bit integers are reported as `INCONCLUSIVE` before
  TLC runs, naming where the value came from.
