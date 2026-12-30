# CI runner evaluation

Compares GitHub-hosted runners, Blacksmith and Depot for `lautalom/piluz`. Vendor prices and limits were read on 2026-12-27.

Blacksmith and Depot GitHub Actions runners only work for repositories owned by a GitHub organization ([Blacksmith quickstart](https://docs.blacksmith.sh/introduction/quickstart), [Depot overview](https://depot.dev/docs/github-actions/overview)). `lautalom/piluz` belongs to a personal account, so neither can run its jobs unless the repository moves to an organization. Until then, stay on GitHub-hosted runners.

## Baseline

Measured 2026-12-25 to 2026-12-27.

| | `ci.yml` (last 15 passing runs) | `release.yml` (last 3 passing runs) |
| --- | --- | --- |
| Average wall time | 12m19s (median 11m14s) | 15m44s (median 14m46s) |
| Average compute | 45.79 min | 36.11 min |
| Linux / macOS / Windows | 12.27 / 15.93 / 17.58 min | 12.88 / 9.32 / 13.91 min |

At 300 `ci` runs and 8 `release` runs per 30 days, that is 233.7 runner-hours and 63.7 wall-clock hours.

The repository is public, so GitHub bills $0. For a private repository at GitHub's [current 2-core rates](https://docs.github.com/en/billing/reference/actions-runner-pricing) ($0.006 Linux, $0.062 macOS, $0.010 Windows per minute), the same minutes would cost about $1.24 per `ci` run, $0.79 per `release` run and $377 per 30 days, before per-job rounding. Private repositories also get smaller 2-vCPU Linux and Windows runners, so real minutes would be higher.

### Cache

The repository held 11 to 14 caches totaling 10.7 to 14.4 GB, over the 10 GB default limit. Evicted caches caused cold builds: `test (macos-latest)` went from 7m02s to 17m45s, and `test (ubuntu-latest)` from 5m21s to 15m43s (run 52114221021 on `main`) and 22m52s (PR #7, run 52115910233).

A run for one tag cannot restore a cache made by a run for another tag. It can restore caches from the default branch ([GitHub caching reference](https://docs.github.com/en/actions/reference/workflows-and-actions/dependency-caching)). `release.yml` restores the cache that the `release-cache` jobs of `ci.yml` save on `main`.

The 10 GB limit is a default. The owner of a personal repository can raise it and pay for the extra storage. GitHub's example price for 50 GB is $2.80 per month. This addresses eviction without changing runners or ownership.

## Comparison

| | GitHub-hosted | Blacksmith | Depot |
| --- | --- | --- | --- |
| Works on a personal account | yes | no | no |
| Base price | $0 for public repos | pay per minute | $20/month (2,000 min, 1 user) or $200/month (20,000 min) |
| Linux | 4 vCPU x64 | $0.004/min for 2 vCPU, scales with vCPU count; 2 to 32 vCPU | $0.006/min for 2 vCPU, $0.012 for 4; x64 and Graviton4 |
| macOS | 3-vCPU M1, 7 GB | $0.08/min, 6-vCPU M4 (12-vCPU costs double) | $0.08/min, M2 and M4 |
| Windows | 4 vCPU | $0.008/min for 2 vCPU; Server 2025 only, public beta | $0.008/min for 2 vCPU, $0.016 for 4; Server 2022 and 2025 |
| Cache | 10 GB default, billed above | 25 GB per repo per week free, on local infrastructure | 25 GB storage on the $20 plan, $0.20/GB/month above |

Blacksmith gives each organization 3,000 free x64 2-vCPU minutes per month. Larger and non-Linux runners use them faster: one 6-vCPU macOS minute counts as 20. It also runs an open-source program for actively maintained public repositories with a permissive license and clear community usage. The pricing page does not say how many minutes it grants. Jobs that can wait up to 24 hours get 40% off with flex scheduling, which does not suit pull request checks ([pricing](https://www.blacksmith.sh/pricing), [runners](https://docs.blacksmith.sh/blacksmith-runners/overview)).

Blacksmith redirects `actions/cache` and popular third-party cache actions to its own cache with no workflow change. By default it keeps GitHub's branch and tag scoping. A dashboard setting turns scoping off ([cache docs](https://docs.blacksmith.sh/blacksmith-caching/dependencies-actions)). Leave it on: with it off, a release build could restore a cache written by a pull request.

Depot's plans include remote caching for tools such as Docker BuildKit and `sccache`. This repository builds no Docker images, and the monthly fee applies even in quiet months, so Blacksmith is the better fit of the two ([pricing](https://depot.dev/pricing), [runner types](https://depot.dev/docs/github-actions/runner-types)).

## Projection

These are estimates. No Piluz job has run on Blacksmith or Depot. The working assumption is that `ci.yml` drops to 3-5 minutes and `release.yml` to 4-6 minutes, about 2.5 to 4 times faster. Blacksmith's own savings figures assume 2 times. Steps such as `apt-get`, downloads and artifact uploads may not speed up at all.

| Per 30 days | Wall-clock hours | Blacksmith, list price | Depot, list price |
| --- | --- | --- | --- |
| No speedup | 63.7 | $493 | $528 |
| 2 times faster | 31.9 | $240 | $268 |
| 3-5 min `ci`, 4-6 min `release` | 16 to 26 | $114 to $190 | $138 to $216 |

The dollar figures assume 4-vCPU Linux and Windows and the smallest macOS runner, subtract each vendor's included minutes, and (for Depot) add the $20 fee. An open-source grant could lower the Blacksmith figure. macOS is about three quarters of the Blacksmith compute cost. Staying on GitHub-hosted runners costs $0.

## Release builds

`RELEASE_LINUX_RUNNER` must stay on an Ubuntu 22.04 image (glibc 2.35). A binary built on 24.04 can require glibc 2.39 and fail to start on older distributions. Blacksmith has deprecated its 22.04 images, so leave this variable unset.

The release jobs hold the Apple signing secrets, and `publish` holds `PILUZ_UPDATE_ED25519_KEY`, which signs automatic updates. A runner vendor that hosts those jobs can read them. Try the `ci.yml` variables first.

## Switching to Blacksmith

1. Move the repository to a GitHub organization. Installed copies of Piluz fetch updates from a `github.com/lautalom/piluz` URL, so confirm that GitHub's transfer redirect serves it and never create a new repository under the old name.
2. Apply to the open-source program and check the result.
3. Install the Blacksmith GitHub App on the repository.
4. Set the variables, replacing `ORG`:

```sh
gh variable set CI_LIGHT_RUNNER --body blacksmith-2vcpu-ubuntu-2404 -R ORG/piluz
gh variable set CI_LINUX_RUNNER --body blacksmith-4vcpu-ubuntu-2404 -R ORG/piluz
gh variable set CI_MACOS_RUNNER --body blacksmith-6vcpu-macos-latest -R ORG/piluz
gh variable set CI_WINDOWS_RUNNER --body blacksmith-4vcpu-windows-2025 -R ORG/piluz
```

To revert to GitHub-hosted runners:

```sh
gh variable delete CI_LIGHT_RUNNER -R ORG/piluz
gh variable delete CI_LINUX_RUNNER -R ORG/piluz
gh variable delete CI_MACOS_RUNNER -R ORG/piluz
gh variable delete CI_WINDOWS_RUNNER -R ORG/piluz
```

Release builds are optional. The Windows label also moves the build from Server 2022 to Server 2025 (beta):

```sh
gh variable set RELEASE_MACOS_RUNNER --body blacksmith-6vcpu-macos-15 -R ORG/piluz
gh variable set RELEASE_WINDOWS_RUNNER --body blacksmith-4vcpu-windows-2025 -R ORG/piluz
```

```sh
gh variable delete RELEASE_MACOS_RUNNER -R ORG/piluz
gh variable delete RELEASE_WINDOWS_RUNNER -R ORG/piluz
```

The `RELEASE_*` build runners also apply to the `release` and `release-cache` jobs of `ci.yml`. The latter fill the cache for `release.yml`.

`RELEASE_PUBLISH_RUNNER` also exists, for `publish` and `build-signer-uncached`. Both are short jobs, so there is little reason to set it.

## Workflow changes that need no vendor

[`pingdotgg/t3code`](https://github.com/pingdotgg/t3code/tree/main/.github/workflows) runs on Blacksmith. Its `ci.yml` also skips jobs a pull request cannot affect, runs lint and tests on separate runners and saves some caches only from `main`. Those patterns work on GitHub-hosted runners too. Compare them with the merged pull requests [#8](https://github.com/lautalom/piluz/pull/8), [#9](https://github.com/lautalom/piluz/pull/9) and [#10](https://github.com/lautalom/piluz/pull/10).
