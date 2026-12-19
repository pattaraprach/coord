import assert from "node:assert/strict";
import test from "node:test";
import {
  AUTO_PROFILE_VALUE,
  ROTATION_PHASE_LABELS,
  buildRotateRequest,
  defaultTargetProfile,
  eligibleTargetProfiles,
  formatProfileStatus,
  isProfileInCooldown,
  isRotationInProgress,
  nextHealthyProfile,
  rotationPhaseLabel,
  sortCoordinatorProfiles,
} from "./snapshot.ts";

test("rotationPhaseLabel maps all 7 backend handoff phases and surfaces failed problem detail", () => {
  const expected = {
    queued: "Waiting for the current coordinator to finish",
    spawning: "Starting fresh coordinator session",
    booting: "Sending deterministic boot packet",
    awaiting_accept: "Waiting for the new coordinator to accept",
    flipping: "Switching active coordinator authority",
    active: "New coordinator active",
    failed: "Handoff halted",
  };

  for (const [phase, label] of Object.entries(expected)) {
    assert.equal(ROTATION_PHASE_LABELS[phase], label);
    assert.equal(rotationPhaseLabel(phase), label);
  }

  assert.equal(
    rotationPhaseLabel("failed", "All coordinator profiles in cooldown"),
    "All coordinator profiles in cooldown",
  );
  assert.equal(rotationPhaseLabel("failed", "   "), "Handoff halted");
  assert.equal(rotationPhaseLabel("failed", null), "Handoff halted");

  for (const activePhase of ["queued", "spawning", "booting", "awaiting_accept", "flipping"]) {
    assert.equal(isRotationInProgress(activePhase), true, `expected ${activePhase} to be in progress`);
  }
  for (const restingPhase of ["active", "failed", "available", undefined]) {
    assert.equal(isRotationInProgress(restingPhase), false, `expected ${String(restingPhase)} not in progress`);
  }
});

test("formatProfileStatus formats remaining cooldown minutes and transitions expired cooldown to Ready", () => {
  const now = 1_797_480_000;

  assert.equal(formatProfileStatus({ status: "active", cooldownUntil: 0 }, now), "Active");
  assert.equal(formatProfileStatus({ status: "ready", cooldownUntil: 0 }, now), "Ready");
  assert.equal(formatProfileStatus({ status: "disabled", cooldownUntil: 0 }, now), "Disabled");

  const cooling42m = { status: "cooldown", cooldownUntil: now + 42 * 60 };
  assert.equal(isProfileInCooldown(cooling42m, now), true);
  assert.equal(formatProfileStatus(cooling42m, now), "Cooldown 42m");

  const cooling25s = { status: "cooldown", cooldownUntil: now + 25 };
  assert.equal(isProfileInCooldown(cooling25s, now), true);
  assert.equal(formatProfileStatus(cooling25s, now), "Cooldown 1m");

  const expiredCooldown = { status: "cooldown", cooldownUntil: now };
  assert.equal(isProfileInCooldown(expiredCooldown, now), false);
  assert.equal(formatProfileStatus(expiredCooldown, now), "Ready");

  const pastCooldown = { status: "cooldown", cooldownUntil: now - 120 };
  assert.equal(isProfileInCooldown(pastCooldown, now), false);
  assert.equal(formatProfileStatus(pastCooldown, now), "Ready");
});

test("buildRotateRequest builds unified POST /api/rotate payloads for rotate, set_auto, and clear_cooldown", () => {
  assert.deepEqual(
    buildRotateRequest({
      action: "rotate",
      generation: 14,
      policy: "ring:v1:7a9f2c1b",
      profile: "claude-p",
      force: true,
    }),
    {
      action: "rotate",
      generation: 14,
      policy: "ring:v1:7a9f2c1b",
      profile: "claude-p",
      force: true,
    },
  );

  assert.deepEqual(
    buildRotateRequest({
      action: "rotate",
      generation: 14,
      policy: "ring:v1:7a9f2c1b",
      profile: AUTO_PROFILE_VALUE,
      force: false,
    }),
    {
      action: "rotate",
      generation: 14,
      policy: "ring:v1:7a9f2c1b",
    },
  );

  assert.deepEqual(
    buildRotateRequest({
      action: "set_auto",
      generation: 14,
      policy: "ring:v1:7a9f2c1b",
      automatic: true,
      hygieneIntervalSecs: 28800,
    }),
    {
      action: "set_auto",
      generation: 14,
      policy: "ring:v1:7a9f2c1b",
      automatic: true,
      hygieneIntervalSecs: 28800,
    },
  );

  assert.deepEqual(
    buildRotateRequest({
      action: "set_auto",
      generation: 14,
      automatic: false,
    }),
    {
      action: "set_auto",
      generation: 14,
      automatic: false,
    },
  );

  assert.deepEqual(
    buildRotateRequest({
      action: "clear_cooldown",
      profile: " claude ",
    }),
    {
      action: "clear_cooldown",
      profile: "claude",
    },
  );
});

test("profile failover ring sorting, enabled filtering, and target profile defaults", () => {
  const now = 1_797_480_000;
  const input = [
    {
      id: "claude",
      label: "Claude API Fallback",
      priority: 3,
      status: "cooldown",
      cooldownUntil: now + 1800,
      lastError: "429 usage limit reached",
    },
    {
      id: "claude-off",
      label: "Disabled Profile",
      priority: 0,
      status: "disabled",
      cooldownUntil: 0,
      lastError: "",
    },
    {
      id: "claude-p",
      label: "Claude Pro (P)",
      priority: 2,
      status: "ready",
      cooldownUntil: 0,
      lastError: "",
    },
    {
      id: "claude-m",
      label: "Claude Max (M)",
      priority: 1,
      status: "active",
      cooldownUntil: 0,
      lastError: "",
    },
  ];

  const sorted = sortCoordinatorProfiles(input);
  assert.deepEqual(
    sorted.map((p) => p.id),
    ["claude-off", "claude-m", "claude-p", "claude"],
  );
  // Does not mutate input order
  assert.equal(input[0].id, "claude");

  const enabled = eligibleTargetProfiles(input);
  assert.deepEqual(
    enabled.map((p) => p.id),
    ["claude-m", "claude-p", "claude"],
  );

  assert.equal(nextHealthyProfile(input, now)?.id, "claude-m");
  assert.equal(defaultTargetProfile(input, null, now), AUTO_PROFILE_VALUE);
  assert.equal(defaultTargetProfile(input, "claude-p", now), "claude-p");
  assert.equal(defaultTargetProfile(input, "claude", now), AUTO_PROFILE_VALUE);
  assert.equal(defaultTargetProfile(input, "claude-off", now), AUTO_PROFILE_VALUE);

  const allCooled = [
    { ...input[0], priority: 1 },
    { ...input[1], priority: 2 },
  ];
  assert.equal(nextHealthyProfile(allCooled, now), null);
  assert.equal(nextHealthyProfile(allCooled, now + 1800)?.id, "claude");
});
