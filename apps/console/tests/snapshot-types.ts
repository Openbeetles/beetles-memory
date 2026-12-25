import snapshots from "./fixtures/console-contract-snapshots.json";
import type {
  ConsoleApiGovernanceModel,
  ConsoleApiGovernanceModelConnectionReport,
  ConsoleApiOllamaPreflight,
  ConsoleApiOllamaTransparentStatus,
  ConsoleApiOverview,
  ConsoleApiRuntimeSkillOwnerLocator,
  ConsoleApiSkillDetail,
  ConsoleApiSkillList,
  ConsoleApiSkillMutation,
  ConsoleApiWorkbenchReport,
} from "../src/lib/types";

type WidenStringLiterals<T> = T extends string
  ? string
  : T extends readonly (infer U)[]
    ? readonly WidenStringLiterals<U>[]
    : T extends object
      ? { [K in keyof T]: WidenStringLiterals<T[K]> }
      : T;

type UnionKeys<T> = T extends object ? keyof T : never;

type PropOfUnion<T, K extends PropertyKey> = T extends object
  ? K extends keyof T
    ? T[K]
    : never
  : never;

type ExactShape<Actual, Expected> = unknown extends Expected
  ? Actual
  : Actual extends readonly (infer AU)[]
    ? NonNullable<Expected> extends readonly (infer EU)[]
      ? readonly ExactShape<AU, EU>[]
      : never
    : Actual extends object
      ? NonNullable<Expected> extends object
        ? {
            [K in keyof Actual]: K extends UnionKeys<NonNullable<Expected>>
              ? ExactShape<Actual[K], PropOfUnion<NonNullable<Expected>, K>>
              : never;
          }
        : never
      : Actual;

function assertSnapshotContract<Expected>() {
  return <Actual extends WidenStringLiterals<Expected>>(
    value: Actual & ExactShape<Actual, Expected>,
  ): Actual => value;
}

export const _checkedProfiles: readonly string[] = snapshots.profiles;
export const _checkedLocator =
  assertSnapshotContract<ConsoleApiRuntimeSkillOwnerLocator>()(
    snapshots.runtimeSkillOwnerLocator,
  );
export const _checkedOverview =
  assertSnapshotContract<ConsoleApiOverview>()(snapshots.overview);
export const _checkedWorkbenchReady =
  assertSnapshotContract<ConsoleApiWorkbenchReport>()(snapshots.workbenchReady);
export const _checkedWorkbenchNullCounts =
  assertSnapshotContract<ConsoleApiWorkbenchReport>()(
    snapshots.workbenchNullCounts,
  );
export const _checkedSkillListReady =
  assertSnapshotContract<ConsoleApiSkillList>()(snapshots.skillListReady);
export const _checkedSkillListUnavailable =
  assertSnapshotContract<ConsoleApiSkillList>()(
    snapshots.skillListUnavailable,
  );
export const _checkedSkillDetail =
  assertSnapshotContract<ConsoleApiSkillDetail>()(snapshots.skillDetail);
export const _checkedSkillMutation =
  assertSnapshotContract<ConsoleApiSkillMutation>()(snapshots.skillMutation);
export const _checkedGovernanceModel =
  assertSnapshotContract<ConsoleApiGovernanceModel>()(
    snapshots.governanceModel,
  );
export const _checkedGovernanceModelConnection =
  assertSnapshotContract<ConsoleApiGovernanceModelConnectionReport>()(
    snapshots.governanceModelConnection,
  );
export const _checkedOllamaStatus =
  assertSnapshotContract<ConsoleApiOllamaTransparentStatus>()(
    snapshots.ollamaTransparentStatus,
  );
export const _checkedOllamaPreflight =
  assertSnapshotContract<ConsoleApiOllamaPreflight>()(
    snapshots.ollamaTransparentPreflight,
  );

// Negative traps proving extra unknown keys and missing required keys fail tsc.
export const _rejectExtraKey =
  assertSnapshotContract<ConsoleApiRuntimeSkillOwnerLocator>()({
    ...snapshots.runtimeSkillOwnerLocator,
    // @ts-expect-error extra unknown property must fail ExactShape
    unexpected_drift_field: true,
  });
// @ts-expect-error missing required property must fail WidenStringLiterals
export const _rejectMissingKey = assertSnapshotContract<ConsoleApiRuntimeSkillOwnerLocator>()({
  owning_scope: snapshots.runtimeSkillOwnerLocator.owning_scope,
  owner_id: snapshots.runtimeSkillOwnerLocator.owner_id,
});
