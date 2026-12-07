# Upstream OKF reference bundles

The four reference bundles of the OKF specification repository, copied unmodified. `okf-validator` and `okf_parser::bundle::conformance` test against them: each must pass `okf-rs validate --conformance` with no error and no warning ([`docs/migration-okf-03.md`](../../../docs/migration-okf-03.md), PR 2).

| | |
|---|---|
| Repository | [`open-knowledge-format/open-knowledge-format`](https://github.com/open-knowledge-format/open-knowledge-format) |
| Path | `bundles/` |
| Commit | `527e81aff55992be21507e97004286789126f88c`, the commit okf-rs pins the specification at ([`docs/okf-spec/`](../../../docs/okf-spec/README.md)) |
| License | Apache License 2.0, copied unmodified as [`LICENSE.md`](LICENSE.md) |

| Bundle | Files | What it shows |
|---|---|---|
| `acme_retail/` | 19 | Attested Computations, `superseded_by`, a `log.md`, assets (`viz.html`, a Python attester) |
| `crypto_bitcoin/` | 16 | Tables, joins and metrics under `references/` |
| `ga4/` | 15 | One dataset, one table, metrics |
| `stackoverflow/` | 33 | The largest: many tables, joins and reference concepts |

Every file except this README, `.ignore` and `.gitattributes` is the upstream blob at the pinned commit. To check:

```sh
git clone https://github.com/open-knowledge-format/open-knowledge-format.git upstream
git -C upstream ls-tree -r 527e81aff55992be21507e97004286789126f88c bundles --format='%(objectname) %(path)' | sed 's# bundles/# #' | sort > upstream.txt
(cd tests/fixtures/okf-reference && for f in $(find acme_retail crypto_bitcoin ga4 stackoverflow -type f | sort); do echo "$(git hash-object --no-filters "$f") $f"; done) | sort | diff upstream.txt -
```

`.ignore` keeps these files out of okf-rs's scan of this repository. Don't edit the bundles; to move to a newer upstream commit, copy them again and update this README and `docs/okf-spec/` together.
