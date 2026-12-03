# repoprobe (working name)

One place for people and AI agents to see, build and analyse every configuration of every
repository in a VS Code workspace, and to know whether clangd can analyse them without gaps.

Work in progress. The specification lives in the author's notes; this repository holds the code
and the test fixtures.

- `tests/fixtures/messy/`: a generator for a large, synthetic "messy" workspace (more than
  10,000 files in one repository, mixed encodings, several repositories in one
  `.code-workspace`) used to check every stage.
