const { test, describe } = require("node:test");
const assert = require("node:assert/strict");
const { taskDescriptionFor } = require("./helpers/crc-agent.js");
const { resumePromptFromScript } = require("./helpers/session-harness.js");

const RESUME_PROMPT = resumePromptFromScript();

describe("task-description hook", () => {
  test("normalises whitespace", () => {
    assert.equal(taskDescriptionFor("  Fix   the\n\tbug  "), "Fix the bug");
  });

  test("truncates to 500 characters", () => {
    assert.equal(taskDescriptionFor("a".repeat(600)).length, 500);
  });

  test("ignores empty and non-string prompts", () => {
    assert.equal(taskDescriptionFor(""), null);
    assert.equal(taskDescriptionFor("   \n "), null);
    assert.equal(taskDescriptionFor(undefined), null);
    assert.equal(taskDescriptionFor(42), null);
  });

  test("ignores the resume prompt the entrypoint sends after a restart", () => {
    assert.equal(taskDescriptionFor(RESUME_PROMPT, { resumePrompt: RESUME_PROMPT }), null);
  });

  test("still records real prompts while a resume prompt is configured", () => {
    assert.equal(taskDescriptionFor("Address issue #84", { resumePrompt: RESUME_PROMPT }), "Address issue #84");
  });

  test("records the resume prompt text when it is not the configured resume prompt", () => {
    assert.equal(taskDescriptionFor(RESUME_PROMPT, { resumePrompt: "something else" }), RESUME_PROMPT);
  });
});
