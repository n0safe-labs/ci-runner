# Create and publish `n0safe-labs/ci-runner`

The repository is prepared locally as a Git project. It should be private initially because it documents internal runner infrastructure, Cloudflare routing and deployment paths. No credentials or live environment values are included.

## Requirements on the Mac

- Git
- GitHub CLI (`gh`)
- `gh auth login` authenticated to the account that can create repositories in `n0safe-labs`
- `gh auth status` succeeds

## Publish

From the extracted repository root:

```bash
./scripts/publish-to-github.sh
```

The script:

1. Checks Git and GitHub CLI authentication.
2. Creates `n0safe-labs/ci-runner` as a private repository if it does not exist.
3. If it already exists, adds it as `origin` if required.
4. Pushes the local `main` branch.

It does not add secrets, enable Actions secrets, or change branch protection. Configure any desired rules after reviewing the initial content.

## Manual alternative

```bash
gh repo create n0safe-labs/ci-runner \
  --private \
  --description "Provider-neutral CI runner control plane and setup docs"

git remote add origin https://github.com/n0safe-labs/ci-runner.git
git branch -M main
git push -u origin main
```
