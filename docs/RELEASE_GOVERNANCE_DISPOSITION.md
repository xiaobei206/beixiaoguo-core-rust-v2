# Release governance disposition — main branch protection waiver

status: OWNER_ACCEPTED_UNPROTECTED_MAIN
branch: main
protection_required: false
access_control: MAINTAINER_AND_ROTATOR_ONLY_ASSERTED
authorized_by: Repository maintainer
decision_date_utc: 2026-12-09
risk_acceptance: The maintainer accepts the residual risk that GitHub does not mechanically protect main because repository code-write access is asserted to be limited to the maintainer and the Rotator execution identity.
authorization_evidence: Explicit maintainer instruction recorded in the 2026-12-09 project conversation.

This record is an explicit maintainer governance decision, not evidence that GitHub branch protection is enabled or that collaborator permissions were independently verified. It waives only RGL-037 as an owner-accepted, unverified governance risk. All per-release source SHA, semantic tag, rights approval, license disposition, exact build run/artifact, immutable digest, CI, package integrity and published-asset hash checks remain mandatory.
