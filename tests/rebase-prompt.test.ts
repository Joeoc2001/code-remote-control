import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { buildRebasePrompt, buildRestackPrompt } from "@crc/shared/prompts";

const pullRequest = {
  kind: "pull_request",
  reference: "#12",
  url: "https://github.com/acme/widgets/pull/12",
  targetBranch: "main",
} as const;

const mergeRequest = {
  kind: "merge_request",
  reference: "!34",
  url: "https://gitlab.com/acme/widgets/-/merge_requests/34",
  targetBranch: "main",
} as const;

describe("buildRebasePrompt", () => {
  test("names the pull request and its url", () => {
    const prompt = buildRebasePrompt(pullRequest);
    assert.match(prompt, /^Rebase pull request #12 at https:\/\/github\.com\/acme\/widgets\/pull\/12 onto its target branch `main`/);
  });

  test("names the merge request and its url", () => {
    const prompt = buildRebasePrompt(mergeRequest);
    assert.match(
      prompt,
      /^Rebase merge request !34 at https:\/\/gitlab\.com\/acme\/widgets\/-\/merge_requests\/34 onto its target branch `main`/,
    );
  });

  test("still asks to resolve conflicts and force-push the rebased branch", () => {
    const prompt = buildRebasePrompt(pullRequest);
    assert.match(prompt, /resolving any merge conflicts/);
    assert.match(prompt, /force-push the rebased branch/);
  });

  test("asks to address nits and minor non-blocking suggestions from previous review", () => {
    const prompt = buildRebasePrompt(pullRequest);
    assert.match(prompt, /if previous review left any nits or minor non-blocking suggestions on the pull request, address them too/);
  });

  test("keeps the nit fixes in separate commits on top of the rebase", () => {
    const prompt = buildRebasePrompt(pullRequest);
    assert.match(prompt, /in separate commits on top of the rebase and push those as well/);
  });

  test("makes the nit work conditional on suggestions having been given", () => {
    const prompt = buildRebasePrompt(pullRequest);
    assert.match(prompt, /if no such suggestions were given/);
    assert.match(prompt, /leave it alone rather than guessing/);
  });

  test("tells the agent to skip contentious or scope-expanding suggestions", () => {
    const prompt = buildRebasePrompt(mergeRequest);
    assert.match(prompt, /a suggestion is contentious or would expand the scope of the change/);
  });

  test("does not ask the rebase agent to resolve threads", () => {
    const prompt = buildRebasePrompt(pullRequest);
    assert.doesNotMatch(prompt, /thread/);
    assert.doesNotMatch(prompt, /resolv(e|ing) (the |all |open )?comments/);
  });

  test("uses the review request's own noun throughout", () => {
    assert.doesNotMatch(buildRebasePrompt(mergeRequest), /pull request/);
    assert.doesNotMatch(buildRebasePrompt(pullRequest), /merge request/);
  });
});

describe("buildRestackPrompt", () => {
  const stacked = { ...pullRequest, targetBranch: "feature-11" };

  test("names the target branch and the branches whose commits must be dropped", () => {
    const prompt = buildRestackPrompt(stacked, ["feature-9", "feature-10"]);
    assert.match(prompt, /^Pull request #12 at https:\/\/github\.com\/acme\/widgets\/pull\/12 has been restacked/);
    assert.match(prompt, /directly on top of its target branch `feature-11`/);
    assert.match(prompt, /their branches: `feature-9`, `feature-10`/);
    assert.match(prompt, /Rebase it onto `origin\/feature-11`/);
    assert.match(prompt, /force-push/);
  });

  test("keeps the agent from retargeting and asks it to report materiality", () => {
    const prompt = buildRestackPrompt(stacked, ["feature-9"]);
    assert.match(prompt, /Do not change the pull request's target branch/);
    assert.match(prompt, /\/run\/crc-is-material/);
  });

  test("uses the review request's own noun throughout", () => {
    assert.doesNotMatch(buildRestackPrompt(mergeRequest, ["feature-9"]), /pull request/i);
  });
});

describe("buildRebasePrompt on a stacked review request", () => {
  test("rebases onto the parent's branch rather than main and forbids retargeting", () => {
    const prompt = buildRebasePrompt({ ...pullRequest, targetBranch: "feature-11" });
    assert.match(prompt, /onto its target branch `feature-11`/);
    assert.match(prompt, /Do not change the pull request's target branch/);
  });
});
