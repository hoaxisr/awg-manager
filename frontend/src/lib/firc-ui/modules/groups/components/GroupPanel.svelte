<script lang="ts">
  import { Collapsible } from "bits-ui";
  import { createEventDispatcher, getContext, tick, untrack } from "svelte";
  import { slide } from "svelte/transition";

  import Pagination from "../../../components/Pagination.svelte";
  import Button from "../../../components/ui/Button.svelte";
  import DropdownMenu from "../../../components/ui/DropdownMenu.svelte";
  import Select from "../../../components/ui/Select.svelte";
  import Switch from "../../../components/ui/Switch.svelte";
  import Tooltip from "../../../components/ui/Tooltip.svelte";
  import { groupPrefs } from "../../../data/group-prefs.svelte";
  import { hosts } from "../../../data/hosts.svelte";
  import { journalFocus } from "../../../data/journal-focus.svelte";
  import { locale, t } from "../../../data/locale.svelte";
  import { policies } from "../../../data/policies.svelte";
  import { GROUPS_STORE_CONTEXT, resolveEqual, type GroupsStore } from "../groups.svelte";
  import { LIST_SWITCH_MAX, listKey } from "../lists.svelte";
  import BlockAnswer from "./BlockAnswer.svelte";
  import GroupDuplicateMenu from "./GroupDuplicateMenu.svelte";
  import GroupIcon from "./GroupIcon.svelte";
  import IfacePicker from "./IfacePicker.svelte";
  import ListHeader from "./ListHeader.svelte";
  import ListRuleRow from "./ListRuleRow.svelte";
  import LiveStatus from "./LiveStatus.svelte";
  import RuleRow from "./RuleRow.svelte";
  import RulesSwitch from "./RulesSwitch.svelte";

  import {
    Add,
    Clock,
    Delete,
    Devices,
    Dots,
    Grip,
    GroupCollapse,
    GroupExpand,
    ImportList,
    Refresh,
    RSS,
    Settings,
    SortAsc,
    SortDesc,
    SortNeutral,
  } from "../../../components/ui/icons";
  import { answersItself, BLOCK, DNS } from "../../../data/iface-choices";
  import { dnd_state, draggable, droppable, type Chip } from "../../../lib/dnd";
  import { type Rule } from "../../../types";
  import { defaultRule } from "../../../utils/defaults";
  import { coverageLabel } from "../../../utils/device-picker";
  import { counted } from "../../../utils/plural";
  import { type SortDirection } from "../../../utils/rule-sorter";
  import { ifaceList, isHostsGroup } from "../iface-list";
  import { intervalOptionsFor, parseIntervalSeconds } from "../intervals";
  import { listName } from "../list-name";
  import { healthTag, noFallback, resolverTag } from "../resolve-choice";
  import { nextRulesEnable, rulesEnableState } from "../rules-toggle";

  type Props = {
    group_index: number;
  };

  let { group_index }: Props = $props();

  const store = getContext<GroupsStore>(GROUPS_STORE_CONTEXT);
  if (!store) {
    throw new Error("GroupsStore context is missing");
  }
  const dispatch = createEventDispatcher();

  const PAGE_SIZE = 50;
  let currentPage = $state(1);

  let client_width = $state<number>(Infinity);
  let is_mobile = $derived(client_width <= 700);

  let group = $derived(store.data[group_index]);
  let searchActive = $derived(store.searchActive);
  let searchQuery = $derived(store.normalizedSearch);
  let isGroupSearchMatched = $derived(group ? store.searchMatchedGroupIds.has(group.id) : false);
  let groupNameHighlightParts = $derived(
    group && isGroupSearchMatched
      ? store.getSearchHighlightParts(group.name ?? "", searchQuery)
      : undefined,
  );
  let hasGroupNameSearchHighlight = $derived(Boolean(groupNameHighlightParts));
  let visibleRuleIndices = $derived(store.visibilityMap.get(group_index));
  let effectiveOpen = $derived(group ? (store.open_state[group.id] ?? false) : false);
  let duplicateConflicts = $derived(group ? store.getDuplicateConflictsForGroup(group.id) : []);
  let invalidRuleIds = $derived(group ? (store.invalidRules.get(group.id) ?? []) : []);
  let deviceCount = $derived(
    group ? (group.devices?.allow.length ?? 0) + (group.devices?.deny.length ?? 0) : 0,
  );

  let devicesLabel = $derived(
    coverageLabel(group?.devices, hosts.list, policies.list, t, locale.current),
  );

  let placeNumber = $derived(group_index + 1);
  let selected = $derived(group ? store.isSelected(group.id) : false);

  let ifaceUnsaved = $derived(group ? store.tracker.isFieldDirty(group, "interface") : false);

  let hasList = $derived(Boolean(group?.lists?.length));
  let dnsUnsaved = $derived.by(() => {
    if (
      !group ||
      ifaceList(group).some(answersItself) ||
      !store.tracker.isFieldDirty(group, "resolve")
    )
      return false;
    const saved = store.tracker.baseline.find((g) => g.id === group.id);
    return !resolveEqual(group.resolve, saved?.resolve);
  });
  let resolverTagText = $derived(resolverTag(group, t, dnsUnsaved));
  let isBlock = $derived(group?.interface === BLOCK);
  let dnsHealth = $derived(
    healthTag((group && store.liveOf(group.id)?.resolver) ?? group?.resolver, t, noFallback(group)),
  );
  let listSaved = $derived(
    group ? (group.lists ?? []).every((list) => store.listSaved(group.id, list.id)) : false,
  );
  let ownRulesCount = $derived(group?.rules.length ?? 0);
  let listCount = $derived(group?.lists?.length ?? 0);
  let interval = $derived(group?.lists?.[0]?.interval ?? 86400);
  let syncTip = $derived(
    t(
      !listSaved
        ? "Save the group to sync its list"
        : listCount > 1
          ? "Sync all lists"
          : "Sync List",
    ),
  );

  function syncLists() {
    if (!group || !listSaved) return;
    if (group.lists.length === 1) store.lists.syncList(group.id, group.lists[0].id);
    else store.lists.syncGroup(group.id);
  }

  let anyList = $derived(store.data.some((g) => g.lists?.length));
  const LIST_PAGE_SIZE = store.lists.pageSize;

  const listPageOf = (listId: string) =>
    group ? store.lists.pageState[listKey(group.id, listId)] : undefined;

  $effect(() => {
    if (!group) return;
    for (const list of group.lists ?? []) {
      const state = store.lists.pageState[listKey(group.id, list.id)];
      if (effectiveOpen && !state?.loaded && !state?.failed) {
        store.lists.loadRules(group.id, list.id, 0);
      }
    }
  });

  $effect(() => {
    if (!group || !effectiveOpen) return;
    for (const list of group.lists ?? []) {
      const sig = [
        list.url,
        list.sync?.lastCheck || list.lastUpdate || 0,
        list.rulesTotal ?? 0,
        searchQuery,
        store.listSaved(group.id, list.id),
      ].join("|");
      const groupId = group.id;
      untrack(() => void store.lists.ensureFullList(groupId, list.id, sig));
    }
  });

  function listSwitchTip(listId: string): string {
    const s = group ? store.lists.listSwitchState(group.id, listId) : null;
    if (!s || s.reason === "loading") return t("Reading the list…");
    if (s.reason === "too-many")
      return t("The list has too many rules to switch them all at once (over {n})").replace(
        "{n}",
        String(LIST_SWITCH_MAX),
      );
    if (s.reason === "failed") return t("Could not read the list");
    return t(s.state === "on" ? "Disable all list rules" : "Enable all list rules");
  }

  function toggleListRules(listId: string) {
    if (!group) return;
    const s = store.lists.listSwitchState(group.id, listId);
    if (s.state === "none") return;
    if (store.lists.setListEnabled(group.id, listId, nextRulesEnable(s.state))) {
      store.markDataRevision();
    }
  }

  const isModified = (e: MouseEvent) => e.ctrlKey || e.metaKey || e.shiftKey;

  function claimModified(e: PointerEvent) {
    if (!isModified(e)) return;
    e.preventDefault();
    e.stopPropagation();
  }

  function selectByModifier(e: MouseEvent) {
    if (e.detail === 0 || !isModified(e)) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.shiftKey) store.selectRange(group.id, e.ctrlKey || e.metaKey);
    else store.toggleSelected(group.id);
  }

  function toggleOpen() {
    if (!group) return;
    store.setOpen(group.id, !effectiveOpen);
  }

  type GroupDnD = {
    group_id: string;
    group_index: number;
    name: string;
    count: number;
  };

  type RuleDnD = {
    rule_id: string;
    group_id: string;
    rule_index: number;
    group_index: number;
  };

  const lifted = $derived(
    dnd_state.is_dragging &&
      dnd_state.source_scope === "group" &&
      !!group &&
      store.draggedIds(dnd_state.source.group_id).includes(group.id),
  );

  function groupChip(): Chip {
    const dragged = group ? store.draggedIds(group.id).length : 1;
    if (dragged > 1) {
      const text = counted(
        dragged,
        locale.current,
        t("{n} group"),
        t("{n} groups (2-4)"),
        t("{n} groups"),
      );
      return { parts: [text] };
    }
    const n = group?.rules.length ?? 0;
    return {
      parts: [
        group?.name || t("group name..."),
        {
          text: counted(n, locale.current, t("{n} rule"), t("{n} rules (2-4)"), t("{n} rules")),
          muted: true,
        },
      ],
    };
  }

  function dropOnHeader(source: RuleDnD) {
    store.changeRuleIndex(source.group_index, source.rule_index, group_index, 0, "", "before");
  }

  let totalRulesCount = $derived(
    searchActive && Array.isArray(visibleRuleIndices)
      ? visibleRuleIndices.length
      : (group?.rules.length ?? 0),
  );

  let usePagination = $derived(totalRulesCount > PAGE_SIZE);

  let switchIndices = $derived(
    searchActive && Array.isArray(visibleRuleIndices) ? visibleRuleIndices : null,
  );
  let rulesState = $derived(
    group
      ? rulesEnableState(
          switchIndices ? switchIndices.map((i) => group.rules[i]).filter(Boolean) : group.rules,
        )
      : "none",
  );

  function toggleAllRules() {
    store.setRulesEnabled(group_index, switchIndices, nextRulesEnable(rulesState));
  }

  let compact = $derived(groupPrefs.current.compact);

  $effect(() => {
    if (searchActive && visibleRuleIndices) {
      currentPage = 1;
    }
  });

  $effect(() => {
    const maxPage = Math.ceil(totalRulesCount / PAGE_SIZE);
    if (currentPage > maxPage && maxPage > 0) {
      currentPage = 1;
    }
  });

  let displayedRules = $derived.by(() => {
    if (!group) return [];
    let rulesToRender: { rule: Rule; originalIndex: number }[] = [];

    let sourceIndices: number[] = [];
    if (searchActive && Array.isArray(visibleRuleIndices)) {
      sourceIndices = visibleRuleIndices;
    } else {
      sourceIndices = new Array(group.rules.length);
      for (let i = 0; i < group.rules.length; i++) sourceIndices[i] = i;
    }

    let startIndex = 0;
    let endIndex = sourceIndices.length;

    if (usePagination) {
      startIndex = (currentPage - 1) * PAGE_SIZE;
      endIndex = Math.min(startIndex + PAGE_SIZE, sourceIndices.length);
    }

    for (let i = startIndex; i < endIndex; i++) {
      const idx = sourceIndices[i];
      if (group.rules[idx]) {
        rulesToRender.push({ rule: group.rules[idx], originalIndex: idx });
      }
    }
    return rulesToRender;
  });

  let reportedFinished = false;
  $effect(() => {
    if (searchActive) return;
    if (!reportedFinished && (totalRulesCount === 0 || displayedRules.length > 0)) {
      reportedFinished = true;
      store.handleGroupFinished();
    }
  });

  let sorted = $state(false);
  let sortDirection = $state<SortDirection>("asc");
  let initialOrderIds = $state<string[] | null>(null);

  function handleSort() {
    if (!group) return;
    if (!initialOrderIds) {
      initialOrderIds = group.rules.map((rule) => rule.id);
    }

    if (sorted && sortDirection === "desc") {
      sorted = false;
      sortDirection = "asc";

      if (initialOrderIds) {
        store.restoreGroupRulesOrder(group_index, initialOrderIds);
      }
      return;
    }

    if (sorted) {
      sortDirection = "desc";
    } else {
      sorted = true;
      sortDirection = "asc";
    }

    store.sortGroupRules(group_index, sortDirection);
  }

  function findRulePosition(ruleId: string) {
    if (!group) return -1;
    if (searchActive && Array.isArray(visibleRuleIndices)) {
      const visibleIndex = visibleRuleIndices.findIndex((idx) => group.rules[idx]?.id === ruleId);
      if (visibleIndex >= 0) return visibleIndex;
    }
    return group.rules.findIndex((rule) => rule.id === ruleId);
  }

  function handleDuplicateConflictClick(groupId: string, ruleId: string) {
    const highlighted = store.highlightRuleTemporarily(ruleId);
    if (!highlighted) return;
    store.requestDuplicateRuleFocus(groupId, ruleId);
  }

  $effect(() => {
    if (!group) return;
    const request = store.duplicateFocusRequest;
    if (!request || request.groupId !== group.id) return;

    void (async () => {
      const rulePosition = findRulePosition(request.ruleId);
      if (rulePosition >= 0) {
        currentPage = Math.floor(rulePosition / PAGE_SIZE) + 1;
      }

      store.open_state[group.id] = true;

      await tick();

      if (typeof window !== "undefined") {
        requestAnimationFrame(() => {
          const row = document.querySelector<HTMLElement>(
            `[data-group-uuid="${group.id}"][data-uuid="${request.ruleId}"]`,
          );
          if (row) {
            const rect = row.getBoundingClientRect();
            const inView = rect.top >= 0 && rect.bottom <= window.innerHeight;
            if (!inView) {
              row.scrollIntoView({ behavior: "smooth", block: "center" });
            }
          } else {
            const targetGroup = document.querySelector<HTMLElement>(
              `.group[data-uuid="${group.id}"]`,
            );
            if (targetGroup) {
              const rect = targetGroup.getBoundingClientRect();
              const inView = rect.top >= 0 && rect.bottom <= window.innerHeight;
              if (!inView) {
                targetGroup.scrollIntoView({ behavior: "smooth", block: "center" });
              }
            }
          }
        });
      }

      store.consumeDuplicateRuleFocus(request.groupId, request.ruleId, request.nonce);
    })();
  });

  $effect(() => {
    group?.rules.length;
    if (!sorted) {
      initialOrderIds = null;
    }
  });
</script>

<svelte:window bind:innerWidth={client_width} />

{#if group}
  {#snippet grip()}
    <div class="group-grip" title={t("Drag Group")}>
      <Grip />
    </div>
  {/snippet}

  {#snippet placeButton()}
    <button
      type="button"
      class="place-number"
      class:selected
      aria-pressed={selected}
      aria-label={(selected ? t("Deselect group {name}") : t("Select group {name}")).replace(
        "{name}",
        () => group.name || String(placeNumber),
      )}
      onclick={() => store.toggleSelected(group.id)}>{placeNumber}</button
    >
  {/snippet}

  {#snippet nameField()}
    <div class="group-name-field">
      <input
        type="text"
        size="1"
        placeholder={t("group name...")}
        class="group-name"
        class:search-text-hidden={hasGroupNameSearchHighlight}
        class:has-warning={duplicateConflicts.length > 0}
        bind:value={group.name}
      />
      {#if hasGroupNameSearchHighlight && groupNameHighlightParts}
        <div
          class="search-highlight-overlay group-name-search-overlay"
          class:has-warning={duplicateConflicts.length > 0}
          aria-hidden="true"
        >
          {#each groupNameHighlightParts as part}
            {#if part.matched}
              <mark>{part.text}</mark>
            {:else}
              {part.text}
            {/if}
          {/each}
        </div>
      {/if}
      <span class="name-mirror" aria-hidden="true" class:has-warning={duplicateConflicts.length > 0}
        >{group.name || t("group name...")}</span
      >
      {#if duplicateConflicts.length > 0}
        <GroupDuplicateMenu
          conflicts={duplicateConflicts}
          isRuleHighlighted={store.isRuleHighlighted}
          onConflictClick={handleDuplicateConflictClick}
        />
      {/if}
    </div>
  {/snippet}

  {#snippet badges(withSync: boolean)}
    <div class="group-badges">
      {#if invalidRuleIds.length > 0}
        <button
          type="button"
          class="invalid-badge"
          onclick={() => store.requestDuplicateRuleFocus(group.id, invalidRuleIds[0])}
          >{t("Invalid rules: {count}").replace("{count}", String(invalidRuleIds.length))}</button
        >
      {/if}
      {#if hasList}
        <span class="list-badge"
          ><RSS size={12} />{listCount > 1
            ? counted(
                listCount,
                locale.current,
                t("{n} list"),
                t("{n} lists (2-4)"),
                t("{n} lists"),
              )
            : t("list")}</span
        >
        {#if withSync}
          <Tooltip value={syncTip}>
            <button
              type="button"
              class="badge-sync"
              class:inactive={!listSaved}
              aria-label={syncTip}
              aria-disabled={!listSaved}
              onclick={syncLists}
            >
              <Refresh size={14} />
            </button>
          </Tooltip>
        {/if}
      {/if}
      {#if resolverTagText}
        <span
          class="resolver-badge"
          class:blocked={isBlock}
          class:whole={isBlock || isHostsGroup(group)}
          class:unsaved={dnsUnsaved}
          title={dnsUnsaved ? `${resolverTagText} · ${t("not saved yet")}` : resolverTagText}
          >{resolverTagText}</span
        >
      {/if}
      {#if dnsHealth}
        <span class="health-wrap">
          <Tooltip value={dnsHealth.tip}>
            <button
              type="button"
              class="health-badge {dnsHealth.kind}"
              onclick={() => journalFocus.open(group.id)}>{dnsHealth.text}</button
            >
          </Tooltip>
        </span>
      {/if}
    </div>
  {/snippet}

  {#snippet intervalSelect(labelled: boolean)}
    <span class="update-interval">
      {#if labelled}
        <span class="interval-label">{t("Update:")}</span>
      {:else}
        <span class="interval-icon" aria-hidden="true"><Clock size={13} /></span>
      {/if}
      <Select
        options={intervalOptionsFor(interval, t)}
        selected={String(interval)}
        onValueChange={(value) => {
          const next = parseIntervalSeconds(value);
          if (next !== null) store.setGroupInterval(group.id, next);
        }}
        class="list-interval"
        ariaLabel={t("Update:")}
        showSelectedDescription={false}
      />
    </span>
  {/snippet}

  {#snippet listsInfo()}
    {#each group.lists ?? [] as list (list.id)}
      <ListHeader {group} {list} />
    {/each}
    {#if hasList}
      <div class="lists-line">
        <div class="lists-line-row">
          {@render intervalSelect(true)}
          <span class="own-count">{ownRulesCount} {t("of its own")}</span>
        </div>
      </div>
    {/if}
  {/snippet}

  {#snippet listsInfoShort()}
    {#each group.lists ?? [] as list, i (list.id)}
      <ListHeader {group} {list} short tail={i === group.lists.length - 1 ? listTail : undefined} />
    {/each}
  {/snippet}

  {#snippet listTail()}
    <span class="own-count short">{ownRulesCount} {t("of its own")}</span>
    {@render intervalSelect(false)}
  {/snippet}

  {#snippet ifaceStack()}
    <div class="iface-stack" class:block={isBlock}>
      <IfacePicker
        bind:value={() => group.interface, (v) => store.setInterface(group, v)}
        live={store.liveOf(group.id)}
        unsaved={ifaceUnsaved}
        closed="active"
        offset={isBlock ? 22 : undefined}
        class="iface-select"
      />
      {#if isBlock}
        <BlockAnswer
          value={group.block ?? "null"}
          onchange={(v) => {
            group.block = v;
            store.markDataRevision();
          }}
        />
      {/if}
    </div>
  {/snippet}

  {#snippet enableSwitch()}
    <Tooltip value={t(group.enable ? "Disable Group" : "Enable Group")}>
      <Switch
        class="enable-group"
        bind:checked={group.enable}
        onCheckedChange={store.markDataRevision}
      />
    </Tooltip>
  {/snippet}

  {#snippet groupMenu()}
    <DropdownMenu>
      {#snippet trigger()}
        <Dots size={20} />
      {/snippet}
      {#snippet item1()}
        <Button
          general
          onclick={() => {
            store.addRuleToGroup(group_index, defaultRule(), true);
            store.open_state[group.id] = true;
          }}
        >
          <div class="dd-icon"><Add size={20} /></div>
          <div class="dd-label">{t("Add Rule")}</div>
        </Button>
      {/snippet}
      {#snippet item2()}
        <Button general onclick={() => dispatch("importRules")}>
          <div class="dd-icon"><ImportList size={20} /></div>
          <div class="dd-label">{t("Import Rule List")}</div>
        </Button>
      {/snippet}
      {#snippet item5()}
        <Button general onclick={() => dispatch("devices")}>
          <div class="dd-icon">
            <span class="devices-icon" class:scoped={deviceCount > 0}>
              <Devices size={20} />
            </span>
          </div>
          <div class="dd-label">{devicesLabel}</div>
        </Button>
      {/snippet}
      {#snippet item4()}
        <Button general onclick={() => store.deleteGroup(group_index)}>
          <div class="dd-icon"><Delete size={20} /></div>
          <div class="dd-label">{t("Delete Group")}</div>
        </Button>
      {/snippet}
      {#snippet item6()}
        <Button general onclick={() => dispatch("settings")}>
          <div class="dd-icon"><Settings size={20} /></div>
          <div class="dd-label">{t("Group Settings")}</div>
        </Button>
      {/snippet}
    </DropdownMenu>
  {/snippet}

  {#snippet collapseTrigger()}
    <Tooltip value={t(effectiveOpen ? "Collapse Group" : "Expand Group")}>
      <Collapsible.Trigger>
        {#if effectiveOpen}
          <GroupCollapse size={20} />
        {:else}
          <GroupExpand size={20} />
        {/if}
      </Collapsible.Trigger>
    </Tooltip>
  {/snippet}

  <div
    class="group"
    class:selected
    class:dnd-origin={lifted}
    role="listitem"
    data-uuid={group.id}
    use:draggable={{
      data: {
        group_id: group.id,
        group_index,
        name: group.name,
        count: group.rules.length,
      } as GroupDnD,
      scope: "group",
      handle: ".group-grip",
      chip: groupChip,
    }}
  >
    <Collapsible.Root open={effectiveOpen} onOpenChange={toggleOpen}>
      <div
        class="group-header"
        class:mobile={is_mobile}
        onpointerdowncapture={claimModified}
        onclickcapture={selectByModifier}
        data-group-index={group_index}
        use:droppable={{
          data: { rule_id: "", rule_index: 0, group_id: group.id, group_index },
          scope: "rule",
          edge: "after",
          onDrop: dropOnHeader,
        }}
      >
        {#if is_mobile}
          <div class="m-top">
            {@render grip()}
            {@render placeButton()}
            <LiveStatus {group} />
            <GroupIcon name={group.icon} />
            <div class="m-name group-name-row">{@render nameField()}</div>
            <div class="m-switch">{@render enableSwitch()}</div>
          </div>
          {@render badges(true)}
          {#if hasList && !compact}
            <div class="m-lists">{@render listsInfoShort()}</div>
          {/if}
          <div class="m-bottom">
            <div class="m-iface">{@render ifaceStack()}</div>
            {@render groupMenu()}
            {@render collapseTrigger()}
          </div>
        {:else}
          <div class="group-left">
            {@render grip()}
            {@render placeButton()}

            <LiveStatus {group} />

            <GroupIcon name={group.icon} />

            <div class="group-name-wrap">
              <div class="group-name-row">
                {@render nameField()}
              </div>
              {@render badges(false)}
              {#if !compact}
                {@render listsInfo()}
              {/if}
            </div>
          </div>

          <div class="group-actions">
            {@render ifaceStack()}

            {@render enableSwitch()}

            {#if hasList}
              <Tooltip value={syncTip}>
                <Button small inactive={!listSaved} aria-disabled={!listSaved} onclick={syncLists}>
                  <Refresh size={20} />
                </Button>
              </Tooltip>
            {:else if anyList}
              <span class="sync-slot" aria-hidden="true"></span>
            {/if}

            <Tooltip value={t("Delete Group")}>
              <Button small onclick={() => store.deleteGroup(group_index)}>
                <Delete size={20} />
              </Button>
            </Tooltip>
            <Tooltip value={t("Add Rule")}>
              <Button
                small
                onclick={() => {
                  store.addRuleToGroup(group_index, defaultRule(), true);
                  store.open_state[group.id] = true;
                }}
              >
                <Add size={20} />
              </Button>
            </Tooltip>
            <Tooltip value={devicesLabel}>
              <Button small onclick={() => dispatch("devices")}>
                <span class="devices-icon" class:scoped={deviceCount > 0}>
                  <Devices size={20} />
                </span>
              </Button>
            </Tooltip>
            <Tooltip value={t("Import Rule List")}>
              <Button small onclick={() => dispatch("importRules")}>
                <ImportList size={20} />
              </Button>
            </Tooltip>
            <Tooltip value={t("Group Settings")}>
              <Button small aria-label={t("Group Settings")} onclick={() => dispatch("settings")}>
                <Settings size={20} />
              </Button>
            </Tooltip>

            {@render collapseTrigger()}
          </div>
        {/if}
      </div>

      <Collapsible.Content>
        <div transition:slide={searchActive ? { duration: 0 } : {}}>
          {#if hasList}
            <div class="rules-section-header">
              <h3>{t("Custom rules")}</h3>
              <span class="rules-section-hint">
                {ownRulesCount} · {t("checked together with the list, same owner")}
              </span>
            </div>
          {/if}
          {#if totalRulesCount > 0}
            <div class="group-rules-header">
              <div class="group-rules-header-column total">
                #{totalRulesCount}
              </div>
              <div class="group-rules-header-column type">{t("Type")}</div>
              <!-- svelte-ignore a11y_click_events_have_key_events -->
              <!-- svelte-ignore a11y_no_static_element_interactions -->
              <div class="group-rules-header-column pattern clickable" onclick={handleSort}>
                {t("Pattern")}
                <div class="sort-icon">
                  {#if sorted && sortDirection === "desc"}
                    <SortAsc size={16} />
                  {:else if sorted}
                    <SortDesc size={16} />
                  {:else}
                    <SortNeutral size={16} />
                  {/if}
                </div>
              </div>
              <div class="group-rules-header-column enabled">
                <Tooltip value={t(rulesState === "on" ? "Disable all rules" : "Enable all rules")}>
                  <RulesSwitch
                    state={rulesState}
                    label={t(rulesState === "on" ? "Disable all rules" : "Enable all rules")}
                    onclick={toggleAllRules}
                  />
                </Tooltip>
                <span class="rules-switch-spacer" aria-hidden="true"></span>
              </div>
            </div>
          {/if}
          <div class="group-rules">
            {#if totalRulesCount > 0}
              {#each displayedRules as { rule, originalIndex }, i (rule.id)}
                <RuleRow
                  key={rule.id}
                  bind:rule={group.rules[originalIndex]}
                  rule_index={originalIndex}
                  {group_index}
                  rule_id={rule.id}
                  group_id={group.id}
                  isHighlighted={store.isRuleHighlighted(rule.id)}
                  style={i % 2 ? "" : "background-color: var(--bg-light)"}
                />
              {/each}
            {/if}
          </div>
          {#if usePagination}
            <Pagination
              totalItems={totalRulesCount}
              pageSize={PAGE_SIZE}
              {currentPage}
              onPageChange={(p) => (currentPage = p)}
            />
          {/if}

          {#each group.lists ?? [] as list (list.id)}
            {@const listPage = listPageOf(list.id)}
            {@const matched =
              listPage?.q === store.normalizedSearch ? listPage.matched : (list.rulesTotal ?? 0)}
            {@const changed = store.lists.ruleEdits(group.id, list.id).length}
            {@const displayed = listPage?.rules ?? []}
            <div class="rules-section-header list-section-header">
              <h3>{t("From the list")}</h3>
              {#if listCount > 1}
                <span class="list-section-name" title={list.url}>{listName(list.url)}</span>
              {/if}
              <span class="rules-section-hint">
                {matched} · {changed}
                {t("changed by hand")}
              </span>
            </div>
            {#if matched > 0}
              <div class="list-rules-header">
                <div class="list-rules-header-column"></div>
                <div class="list-rules-header-column type">{t("Type")}</div>
                <div class="list-rules-header-column pattern">{t("Pattern")}</div>
                <div class="list-rules-header-column enabled">
                  <Tooltip value={listSwitchTip(list.id)}>
                    <RulesSwitch
                      state={store.lists.listSwitchState(group.id, list.id).state}
                      label={listSwitchTip(list.id)}
                      onclick={() => toggleListRules(list.id)}
                    />
                  </Tooltip>
                </div>
              </div>
            {/if}
            <div class="list-rules">
              {#each displayed as rule, i (`${list.id}/${rule.id}`)}
                <ListRuleRow
                  key={`${list.id}/${rule.id}`}
                  bind:rule={displayed[i]}
                  rule_index={(listPage?.offset ?? 0) + i}
                  group_id={group.id}
                  list_id={list.id}
                  style={i % 2 ? "" : "background-color: var(--bg-light)"}
                />
              {/each}
            </div>
            {#if matched > LIST_PAGE_SIZE}
              <Pagination
                totalItems={matched}
                pageSize={LIST_PAGE_SIZE}
                currentPage={Math.floor((listPage?.offset ?? 0) / LIST_PAGE_SIZE) + 1}
                onPageChange={(p) =>
                  store.lists.loadRules(group.id, list.id, (p - 1) * LIST_PAGE_SIZE)}
              />
            {/if}
          {/each}
        </div>
      </Collapsible.Content>
    </Collapsible.Root>
  </div>
{/if}

<style>
  .group {
    & {
      background-color: var(--bg-medium);
      border-radius: 0.5rem;
      border: 1px solid var(--bg-light-extra);
      transition:
        transform 0.12s ease,
        opacity 0.12s ease,
        box-shadow 0.12s ease;
    }
  }

  .group-header {
    & {
      display: flex;
      justify-content: space-between;
      align-items: center;
      column-gap: 0.75rem;
      padding: 0.5rem;
      border-radius: 0.5rem;
      background-color: var(--bg-light);
      position: relative;
    }
  }

  .group-left {
    display: flex;
    align-items: center;
    gap: 0.4rem;
    flex: 1 1 auto;
    min-width: 0;
  }

  .group-grip {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    color: var(--text-2);
    cursor: grab;
    user-select: none;
    -webkit-user-select: none;
    -webkit-user-drag: none;
    -webkit-touch-callout: none;
    touch-action: none;
  }
  .group-grip:hover {
    color: var(--text);
  }

  .group-name {
    & {
      border: none;
      padding: 1px 2px;
      background-color: transparent;
      font-size: 1.3rem;
      font-weight: 600;
      font-family: var(--font);
      color: var(--text);
      border-bottom: 1px solid transparent;
      position: relative;
      top: 0.1rem;
      min-width: 0;
      width: 100%;
      box-sizing: border-box;
      overflow: hidden;
      text-overflow: ellipsis;
    }

    &.has-warning {
      padding-right: 2.2rem;
    }

    &:focus-visible {
      outline: none;
      border-bottom: 1px solid var(--accent);
    }
  }

  .group.selected {
    border-color: var(--accent);
  }

  .place-number {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
    min-width: 1.75rem;
    height: 1.75rem;
    padding: 0 0.3rem;
    box-sizing: border-box;
    border: 1.5px solid transparent;
    border-radius: 0.35rem;
    background: transparent;
    font: 600 0.85rem var(--font);
    color: var(--text-2);
    cursor: pointer;
    transition:
      background-color 0.1s ease-in-out,
      border-color 0.1s ease-in-out,
      color 0.1s ease-in-out;
  }

  .place-number:hover,
  .place-number:focus-visible {
    border-color: var(--text-2);
    outline: none;
  }

  .place-number.selected {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--bg-dark-extra);
  }

  .place-number.selected:focus-visible {
    box-shadow:
      0 0 0 2px var(--bg-light),
      0 0 0 3.5px var(--text-2);
  }

  .group-name-wrap {
    display: flex;
    flex-direction: column;
    position: relative;
    align-items: stretch;
    margin-left: 0.4rem;
    min-width: 0;
    flex: 1 1 auto;
    gap: 0.15rem;
  }

  .group-name-row,
  .group-badges {
    display: flex;
    align-items: center;
    gap: 0.4rem;
    min-width: 0;
  }

  .group-badges {
    flex-wrap: wrap;
    row-gap: 0.25rem;
  }

  .group-badges:empty {
    display: none;
  }

  .list-badge {
    display: inline-flex;
    align-items: center;
    gap: 0.25rem;
    flex-shrink: 0;
    height: 1.35rem;
    padding: 0 0.5rem;
    border-radius: 0.7rem;
    background: color-mix(in oklab, var(--accent) 22%, transparent);
    color: var(--accent);
    font-size: 0.75rem;
    font-weight: 600;
  }

  .resolver-badge,
  .health-badge {
    display: inline-block;
    line-height: 1.35rem;
    flex-shrink: 0;
    max-width: min(22rem, 100%);
    box-sizing: border-box;
    height: 1.35rem;
    padding: 0 0.5rem;
    border-radius: 0.7rem;
    font-size: 0.75rem;
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    background: color-mix(in oklab, var(--text-2) 16%, transparent);
    color: var(--text-2);
  }

  .health-wrap {
    display: contents;
  }

  .health-badge {
    border: 0;
    font-family: inherit;
    cursor: pointer;
  }

  .health-badge.amber {
    background: color-mix(in oklab, var(--orange) 18%, transparent);
    color: var(--orange);
  }

  .resolver-badge.unsaved {
    color: var(--orange);
  }

  .resolver-badge.blocked {
    color: var(--red);
  }

  .health-badge.red {
    background: color-mix(in oklab, var(--red) 18%, transparent);
    color: var(--red);
  }

  .invalid-badge {
    display: inline-flex;
    align-items: center;
    flex-shrink: 0;
    height: 1.35rem;
    padding: 0 0.5rem;
    border: none;
    border-radius: 0.7rem;
    font: 600 0.75rem var(--font);
    background: color-mix(in oklab, var(--red) 18%, transparent);
    color: var(--red);
    cursor: pointer;
  }

  .group-name-wrap :global([data-dropdown-menu-trigger]) {
    position: absolute;
    right: 0;
    top: 0;
    bottom: 0;
    display: flex;
    align-items: center;
    z-index: 2;
  }

  .group-name-field {
    position: relative;
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    flex: 0 1 auto;
    min-width: 4rem;
  }

  .group-name-field > .group-name,
  .name-mirror {
    grid-area: 1 / 1;
  }

  .name-mirror {
    visibility: hidden;
    height: 0;
    min-width: 0;
    overflow: hidden;
    white-space: pre;
    pointer-events: none;
    font-size: 1.3rem;
    font-weight: 600;
    font-family: var(--font);
    padding: 0 20px 0 0;
    margin: 0;
    border: 0;
  }

  .name-mirror.has-warning {
    padding-right: 56px;
  }

  .search-highlight-overlay {
    position: absolute;
    inset: 0;
    width: 100%;
    pointer-events: none;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: pre;
    color: var(--text);
    padding: 0;
    margin: 0;
    box-sizing: border-box;
  }

  .search-highlight-overlay.has-warning {
    padding-right: 2.2rem;
  }

  .group-name-search-overlay {
    transform: translateY(0.1rem);
    font: 600 1.3rem var(--font);
  }

  .search-highlight-overlay mark {
    background: color-mix(in oklab, var(--yellow) 34%, transparent);
    box-shadow:
      inset 0 0 0 1px color-mix(in oklab, var(--yellow) 62%, transparent),
      0 1px 0 color-mix(in oklab, var(--yellow) 30%, transparent);
    color: inherit;
    border-radius: 0.22rem;
  }

  .group-name.search-text-hidden {
    color: transparent;
    -webkit-text-fill-color: transparent;
    caret-color: var(--text);
  }

  .group-name.search-text-hidden:focus,
  .group-name.search-text-hidden:focus-visible {
    color: var(--text);
    -webkit-text-fill-color: var(--text);
  }

  .group-name:focus + .search-highlight-overlay,
  .group-name:focus-visible + .search-highlight-overlay {
    display: none;
  }

  .group-actions {
    & {
      display: flex;
      align-items: center;
      justify-content: center;
      gap: 0.2rem;
    }
    &:global([data-switch-root]) {
      margin: 0 0.3rem;
    }
  }

  /* A small Button's box: 20px icon, 0.4rem padding and a 1px border a side. */
  .sync-slot {
    flex: 0 0 auto;
    width: calc(20px + 0.8rem + 2px);
  }

  .iface-stack {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    min-width: 0;
  }

  .iface-stack :global(.iface-select) {
    max-width: 100%;
  }

  .iface-stack :global(.iface-select [data-select-trigger]) {
    max-width: 100%;
    min-width: 0;
  }

  .iface-stack :global(.block-answer) {
    margin-left: 0.6rem;
  }

  @media (min-width: 701px) {
    .group-header {
      flex-wrap: wrap;
      row-gap: 0.4rem;
    }

    .group-left {
      flex-basis: 24rem;
    }

    .group-actions {
      margin-left: auto;
    }

    .iface-stack {
      align-items: flex-end;
      flex: 0 0 auto;
    }

    .iface-stack :global(.iface-select) {
      display: flex;
      justify-content: flex-end;
      width: clamp(12rem, 25vw, 16.5rem);
    }

    .iface-stack :global(.iface-select [data-select-trigger]),
    .iface-stack :global(.iface-select .selected) {
      width: 100%;
    }

    .iface-stack :global(.iface-select .selected) {
      justify-content: space-between;
    }

    .iface-stack :global(.block-answer) {
      align-self: flex-start;
      margin-left: 0.5rem;
    }
  }

  .rules-section-header {
    display: flex;
    align-items: center;
    gap: 0.6rem;
    padding: 0.6rem 0.6rem 0.2rem;
  }

  .rules-section-header h3 {
    flex: none;
    white-space: nowrap;
    margin: 0;
    font-size: 0.95rem;
    font-weight: 600;
  }

  .rules-section-hint {
    font-size: 0.8rem;
    color: var(--text-2);
  }

  .list-section-name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--font-mono);
    font-size: 0.8rem;
    color: var(--text-2);
  }

  .list-section-header .rules-section-hint {
    flex: none;
  }

  .lists-line {
    margin-left: 0.4rem;
    overflow: hidden;
    font-size: 0.8rem;
    color: var(--text-2);
  }

  .lists-line-row {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    row-gap: 0.3rem;
    margin-left: -0.9rem;
  }

  .lists-line-row > * {
    margin-left: 0.9rem;
  }

  .update-interval {
    display: inline-flex;
    align-items: center;
    gap: 0.3rem;
  }

  .update-interval :global([data-select-trigger]) {
    padding: 0.1rem 0.3rem;
    font-size: 0.85rem;
    color: var(--text-2);
  }

  .update-interval :global(.selected-value) {
    padding-left: 0;
  }

  .own-count {
    position: relative;
  }

  .own-count::before {
    content: "•";
    position: absolute;
    right: calc(100% + 0.25rem);
    opacity: 0.5;
  }

  .list-section-header {
    margin-top: 0.4rem;
    border-top: 1px solid var(--bg-light-extra);
  }

  .list-rules-header {
    display: grid;
    grid-template-columns: 2.5rem 1fr 5.5fr 0.6fr;
    gap: 0.5rem;
    font-size: 0.9rem;
    color: var(--text-2);
    padding-bottom: 0.2rem;
    border-bottom: 1px solid var(--bg-light-extra);
  }

  .list-rules-header-column {
    display: flex;
    align-items: center;
    justify-content: center;
  }

  .list-rules-header-column.type {
    justify-content: flex-start;
    padding-left: 1.1rem;
  }

  .list-rules-header-column.pattern {
    justify-content: flex-start;
    padding-left: 0.5rem;
  }

  .group-rules-header {
    display: grid;
    grid-template-columns: 1.1rem minmax(8rem, 1fr) minmax(0, 4fr) 10rem;
    gap: 0.5rem;
    padding-inline: 0.1rem;
    justify-content: center;
    align-items: center;

    font-size: 0.9rem;
    color: var(--text-2);
    padding-top: 0.6rem;
    padding-bottom: 0.2rem;
    border-bottom: 1px solid var(--bg-light-extra);
  }

  .group-rules-header-column {
    & {
      display: flex;
      align-items: center;
      justify-content: center;
    }

    &.total {
      white-space: nowrap;
    }

    &.type {
      justify-content: flex-start;
      padding-left: 0.7rem;
    }

    &.pattern {
      justify-content: flex-start;
      padding-left: 0.1rem;
    }

    &.enabled {
      justify-content: end;
      gap: 0.5rem;
    }

    &.total :global(svg) {
      position: relative;
      top: -1px;
    }
  }

  .rules-switch-spacer {
    flex: 0 0 auto;
    width: calc(20px + 0.8rem + 2px);
  }

  .clickable {
    cursor: pointer;
    user-select: none;
    transition: color 0.12s ease;
  }

  .clickable:hover {
    color: var(--text);
  }

  .sort-icon {
    margin-left: 0.4rem;
    display: flex;
    align-items: center;
    color: var(--text-2);
  }

  :global {
    [data-collapsible-trigger] {
      & {
        color: var(--text-2);
        background-color: transparent;
        border: 1px solid transparent;
        display: inline-flex;
        align-items: center;
        justify-content: center;
        padding: 0.4rem;
        border-radius: 0.5rem;
        cursor: pointer;
      }

      &:hover {
        background-color: var(--bg-dark);
        color: var(--text);
        border: 1px solid var(--bg-light-extra);
      }
    }
  }

  .group-header.mobile {
    display: flex;
    flex-direction: column;
    align-items: stretch;
    gap: 0.35rem;
    padding: 0.45rem 0.5rem 0.4rem;
  }

  .m-top,
  .m-bottom {
    display: flex;
    align-items: center;
    gap: 0.35rem;
    min-width: 0;
  }

  .m-top .group-grip {
    margin-left: -0.1rem;
  }

  .m-name {
    position: relative;
    display: flex;
    flex: 1 1 auto;
    min-width: 0;
    margin-left: 0.15rem;
  }

  .m-name .group-name-field {
    max-width: 100%;
  }

  .m-name :global([data-dropdown-menu-trigger]) {
    position: absolute;
    right: 0;
    top: 0;
    bottom: 0;
    display: flex;
    align-items: center;
    z-index: 2;
  }

  .m-switch {
    display: flex;
    flex: none;
    align-items: center;
    margin-left: auto;
    padding-left: 0.3rem;
  }

  .group-header.mobile .group-badges {
    flex-wrap: wrap;
  }

  .group-header.mobile .resolver-badge,
  .group-header.mobile .health-wrap {
    flex: 1 1 5.5rem;
    min-width: 5.5rem;
    max-width: max-content;
  }

  .group-header.mobile .resolver-badge.whole {
    flex: 0 0 auto;
    max-width: 100%;
  }

  .group-header.mobile .health-wrap {
    display: flex;
    overflow: hidden;
  }

  .group-header.mobile .health-wrap :global([data-value]),
  .group-header.mobile .health-badge {
    min-width: 0;
    max-width: 100%;
  }

  .badge-sync {
    position: relative;
    display: inline-flex;
    flex-shrink: 0;
    align-items: center;
    justify-content: center;
    width: 1.75rem;
    height: 1.35rem;
    padding: 0;
    border: 0;
    border-radius: 0.7rem;
    background: color-mix(in oklab, var(--accent) 22%, transparent);
    color: var(--accent);
    cursor: pointer;
  }

  .badge-sync:hover,
  .badge-sync:focus-visible {
    background: color-mix(in oklab, var(--accent) 34%, transparent);
    outline: none;
  }

  .badge-sync::after {
    content: "";
    position: absolute;
    inset: -0.3rem -0.15rem;
  }

  .badge-sync.inactive {
    opacity: 0.45;
    cursor: default;
  }

  .m-lists {
    display: flex;
    flex-direction: column;
    gap: 0.25rem;
    min-width: 0;
  }

  .m-lists .own-count.short {
    white-space: nowrap;
  }

  .m-lists .update-interval {
    gap: 0.15rem;
  }

  .interval-icon {
    display: inline-flex;
    opacity: 0.7;
  }

  .m-lists .update-interval :global([data-select-trigger]) {
    min-height: 2rem;
    margin-block: -0.35rem;
    padding: 0 0.2rem;
    font-size: 0.78rem;
  }

  .m-iface {
    flex: 1 1 auto;
    min-width: 0;
  }

  .m-iface .iface-stack {
    width: 100%;
  }

  .m-iface .iface-stack :global(.iface-select),
  .m-iface .iface-stack :global(.iface-select [data-select-trigger]) {
    width: 100%;
    max-width: 100%;
    min-width: 0;
  }

  .m-iface .iface-stack :global(.iface-select [data-select-trigger]) {
    min-height: 2rem;
  }

  @media (max-width: 700px) {
    .group-rules-header {
      display: flex;
      justify-content: flex-end;
      padding: 0.3rem 0.25rem 0.3rem 0;
      & .group-rules-header-column {
        display: none;
      }
      & .group-rules-header-column.enabled {
        display: flex;
        gap: 0.2rem;
      }
    }

    .list-rules-header {
      display: flex;
      justify-content: flex-end;
      padding: 0.3rem 0.85rem 0.3rem 0;
      & .list-rules-header-column {
        display: none;
      }
      & .list-rules-header-column.enabled {
        display: flex;
      }
    }
  }
  .clickable {
    cursor: pointer;
    user-select: none;
    transition: color 0.12s ease;
  }
  .clickable:hover {
    color: var(--text);
  }

  .sort-icon {
    margin-left: 0.4rem;
    display: flex;
    align-items: center;
    color: var(--text-2);
  }
</style>
