<script lang="ts">
  import { onDestroy, onMount, setContext, tick } from "svelte";

  import DevicesDialog from "../../components/DevicesDialog.svelte";
  import PageControls from "../../components/layout/PageControls.svelte";
  import Button from "../../components/ui/Button.svelte";
  import Placeholder from "../../components/ui/Placeholder.svelte";
  import Tooltip from "../../components/ui/Tooltip.svelte";
  import { groupsBridge } from "../../data/groups-bridge.svelte";
  import { fetchHosts } from "../../data/hosts.svelte";
  import { t } from "../../data/locale.svelte";
  import { fetchPolicies } from "../../data/policies.svelte";
  import BulkBar from "./components/BulkBar.svelte";
  import GroupPanel from "./components/GroupPanel.svelte";
  import PoolStrip from "./components/PoolStrip.svelte";
  import Search from "./components/Search.svelte";
  import GroupDialog from "./dialogs/GroupDialog.svelte";
  import ImportConfigDialog from "./dialogs/ImportConfigDialog.svelte";
  import ImportRulesDialog from "./dialogs/ImportRulesDialog.svelte";
  import {
    GROUPS_STORE_CONTEXT,
    GroupsStore,
    type GroupDialogPayload,
    type GroupDragData,
    type GroupDropSlotData,
  } from "./groups.svelte";

  import { GroupsCollapse, GroupsExpand } from "../../components/ui/icons";
  import { answerMode } from "../../data/iface-choices";
  import { dnd_state, droppable } from "../../lib/dnd";
  import { type Group, type Rule } from "../../types";
  import { toast } from "../../utils/events";
  import { groupsFromFile, oldListsOf, type OldLists } from "./groups-data";
  import {
    boxOf,
    edgeScroll,
    marqueeSelection,
    sameIds,
    touches,
    travelled,
    type Point,
  } from "./marquee";
  import { saveBlockerText } from "./save-blocker";

  type Props = {
    onRenderComplete?: () => void;
  };

  let { onRenderComplete }: Props = $props();

  const store = new GroupsStore({ onRenderComplete: () => onRenderComplete?.() });
  setContext(GROUPS_STORE_CONTEXT, store);
  groupsBridge.store = store;

  let importRulesModal = $state<{ open: boolean; groupIndex: number | null }>({
    open: false,
    groupIndex: null,
  });

  let devicesModal = $state<{ open: boolean; groupIndex: number | null }>({
    open: false,
    groupIndex: null,
  });

  let groupDialog = $state<{ open: boolean; mode: "create" | "edit"; groupIndex: number | null }>({
    open: false,
    mode: "create",
    groupIndex: null,
  });

  let importConfigModal = $state<{ open: boolean; fileName: string }>({
    open: false,
    fileName: "",
  });

  let bulkBarHeight = $state(0);
  let bulkBarFocused = $state(false);
  let showBulkBar = $derived(store.selection.length > 0);
  let groupList = $state<HTMLDivElement>();

  function trackBulkBarFocus(event: FocusEvent) {
    bulkBarFocused = Boolean((event.target as Element | null)?.closest?.(".bulk-bar"));
  }

  let bulkBarWasShown = false;
  $effect(() => {
    const shown = showBulkBar;
    if (bulkBarWasShown && !shown && bulkBarFocused) {
      bulkBarFocused = false;
      void tick().then(() => {
        const active = document.activeElement;
        if (active && active !== document.body) return;
        const first = groupList?.querySelector<HTMLElement>(
          ".group-wrapper:not(.is-hidden) .place-number",
        );
        (first ?? groupList)?.focus();
      });
    }
    bulkBarWasShown = shown;
  });

  let importedGroups = $state<Group[]>([]);
  let importedOldLists = $state<OldLists>({ count: 0, urls: [] });
  let isImportingConfig = $state(false);
  let isImportingRules = $state(false);
  let pendingToast = $state<string | null>(null);

  function resetImportConfigModal() {
    importConfigModal = { open: false, fileName: "" };
    importedGroups = [];
    importedOldLists = { count: 0, urls: [] };
  }

  function openImportRulesModal(groupIndex: number) {
    importRulesModal = { open: true, groupIndex };
  }

  function closeImportRulesModal() {
    importRulesModal = { open: false, groupIndex: null };
  }

  function openDevicesModal(groupIndex: number) {
    devicesModal = { open: true, groupIndex };
  }

  function closeDevicesModal() {
    devicesModal = { open: false, groupIndex: null };
    store.markDataRevision();
  }

  function openGroupDialog() {
    groupDialog = { open: true, mode: "create", groupIndex: null };
  }

  function openGroupSettings(groupIndex: number) {
    groupDialog = { open: true, mode: "edit", groupIndex };
  }

  function closeGroupDialog() {
    const closingGroupId =
      groupDialog.mode === "edit" && groupDialog.groupIndex !== null
        ? store.data[groupDialog.groupIndex]?.id
        : undefined;
    if (store.groupFieldError?.group === closingGroupId) {
      store.clearGroupFieldError();
    }
    groupDialog = { ...groupDialog, open: false };
  }

  $effect(() => {
    const fe = store.groupFieldError;
    if (
      !fe ||
      groupDialog.open ||
      !(fe.field.startsWith("resolve") || fe.field === "check" || fe.field === "lists.fetchVia")
    )
      return;
    const idx = store.data.findIndex((g) => g.id === fe.group);
    if (idx >= 0) openGroupSettings(idx);
  });

  async function handleGroupDialogSubmit(payload: GroupDialogPayload) {
    store.clearGroupFieldError();
    if (groupDialog.mode === "edit" && groupDialog.groupIndex !== null) {
      store.updateGroupFromDialog(groupDialog.groupIndex, payload);
    } else {
      await store.createGroupFromDialog(payload);
    }
  }

  function exportConfig() {
    const payload = store.toConfigPayload();
    if (!payload.groups.length) {
      toast.warning(t("Empty config exported"));
    }
    const blob = new Blob([JSON.stringify(payload)], { type: "application/json" });
    const link = document.createElement("a");
    link.href = URL.createObjectURL(blob);
    link.download = "config.firc";
    document.body.appendChild(link);
    link.click();
    document.body.removeChild(link);
  }

  function importConfig(event: Event) {
    const input = event?.currentTarget as HTMLInputElement;
    const file = input?.files?.[0];
    if (!file) {
      toast.error(t("Choose a config file to import."));
      return;
    }

    const reader = new FileReader();
    reader.onload = (event) => {
      try {
        const groups = groupsFromFile(file.name, event.target?.result as string);
        if (!groups?.length) {
          toast.error(t("Invalid config file"));
          return;
        }

        importedGroups = groups;
        importedOldLists = oldListsOf(event.target?.result as string);
        importConfigModal = {
          open: true,
          fileName: file.name,
        };
      } catch (error) {
        console.error("Error parsing CONFIG:", error);
        toast.error(t("Invalid config file"));
      }
    };
    reader.onerror = (event) => {
      console.error("Error reading file:", event.target?.error);
      toast.error(t("Invalid config file"));
    };

    reader.readAsText(file);
    input.value = "";
  }

  async function handleImportRules(event: CustomEvent<{ group_index: number; rules: Rule[] }>) {
    const { group_index, rules } = event.detail;
    if (!rules.length) return;

    isImportingRules = true;
    await tick();
    try {
      await store.addRulesToGroup(group_index, rules);
      /* The count stays outside t(): inside, the key matches no locale entry. */
      pendingToast = t("Imported rules: ") + rules.length;
    } catch (error) {
      console.error("Failed to import rules:", error);
      toast.error(t("Failed to import rules"));
    } finally {
      isImportingRules = false;
    }
  }

  async function handleImportConfig(payload: { groups: Group[]; replace: boolean }) {
    if (!payload.groups.length) return;

    isImportingConfig = true;
    await tick();
    try {
      const cloned = await store.cloneGroupsWithNewIds(payload.groups);
      if (payload.replace) {
        await store.overwriteGroups(cloned);
      } else {
        await store.addGroups(cloned);
      }
      pendingToast = `${t("Config imported")}: ${cloned.length}`;
    } catch (error) {
      console.error("Failed to import config:", error);
      toast.error(t("Failed to import config"));
    } finally {
      isImportingConfig = false;
      resetImportConfigModal();
    }
  }

  $effect(() => {
    const message = pendingToast;
    if (!message) return;
    if (isImportingConfig || isImportingRules) return;
    if (!store.isAllRendered) return;

    let cancelled = false;
    const fire = () => {
      if (cancelled) return;
      if (pendingToast !== message) return;
      toast.success(message);
      pendingToast = null;
    };

    if (typeof requestAnimationFrame === "function") {
      requestAnimationFrame(fire);
    } else {
      setTimeout(fire, 0);
    }

    return () => {
      cancelled = true;
    };
  });

  const INTERACTIVE =
    "input, textarea, select, button, a[href], label, progress, [contenteditable]:not([contenteditable='false']), " +
    "[role='button'], [role='switch'], [role='checkbox'], [role='combobox'], [role='slider'], [role='tab'], " +
    "[tabindex]:not([tabindex='-1']), .group-grip, .grip";
  const NEVER =
    "nav, .bulk-bar, [role='dialog'], [role='menu'], [role='listbox'], [data-dialog-content]";

  type Band = {
    start: Point;
    client: Point;
    additive: boolean;
    base: string[];
    active: boolean;
    hit: string[];
    applied: boolean;
  };

  let band: Band | null = null;
  let bandCards: {
    id: string;
    box: { left: number; top: number; right: number; bottom: number };
  }[] = [];
  let bandBox = $state<{ left: number; top: number; width: number; height: number } | null>(null);
  let bandFrame = 0;

  const pageOf = (e: { clientX: number; clientY: number }): Point => ({
    x: e.clientX + window.scrollX,
    y: e.clientY + window.scrollY,
  });

  function bandStarts(target: Element, modified: boolean): boolean {
    if (!groupList || groupList.getClientRects().length === 0) return false;
    if (target === document.body) return true;
    const main = groupList.closest("main");
    if (!main?.contains(target) || target.closest(NEVER)) return false;
    const control = target.closest(INTERACTIVE);
    if (!control || control.contains(groupList)) return true;
    return modified && Boolean(target.closest(".group-header"));
  }

  function onBandDown(e: PointerEvent) {
    if (e.pointerType !== "mouse" || e.button !== 0 || band || dnd_state.is_dragging) return;
    const target = e.target instanceof Element ? e.target : null;
    const modified = e.ctrlKey || e.metaKey || e.shiftKey;
    if (!target || !bandStarts(target, modified)) return;
    band = {
      start: pageOf(e),
      client: { x: e.clientX, y: e.clientY },
      additive: modified,
      base: [...store.selection],
      active: false,
      hit: [],
      applied: false,
    };
    window.addEventListener("mousedown", holdSelection, true);
    window.addEventListener("pointermove", onBandMove, true);
    window.addEventListener("pointerup", onBandUp, true);
    window.addEventListener("pointercancel", cancelBand, true);
    window.addEventListener("keydown", onBandKey, true);
    window.addEventListener("blur", cancelBand);
  }

  function holdSelection(e: MouseEvent) {
    window.removeEventListener("mousedown", holdSelection, true);
    if (!band || band.active || e.button !== 0) return;
    e.preventDefault();
    const active = document.activeElement as HTMLElement | null;
    if (
      active &&
      active !== document.body &&
      active.matches("input, textarea, select, [contenteditable]")
    ) {
      active.blur();
    }
  }

  function onBandMove(e: PointerEvent) {
    if (!band) return;
    band.client = { x: e.clientX, y: e.clientY };
    if (!band.active) {
      if (dnd_state.is_dragging) return cancelBand();
      if (!travelled(band.start, pageOf(e))) return;
      band.active = true;
      measureCards();
      document.addEventListener("selectstart", preventSelect, true);
      window.getSelection()?.removeAllRanges();
      bandFrame = requestAnimationFrame(bandTick);
    }
    e.preventDefault();
  }

  function bandTick() {
    if (!band?.active) return;
    const step = edgeScroll(band.client.y, window.innerHeight);
    if (step) window.scrollBy(0, step);
    updateBand();
    bandFrame = requestAnimationFrame(bandTick);
  }

  function updateBand() {
    if (!band || !groupList) return;
    const box = boxOf(band.start, pageOf({ clientX: band.client.x, clientY: band.client.y }));
    bandBox = {
      left: box.left - window.scrollX,
      top: box.top - window.scrollY,
      width: box.right - box.left,
      height: box.bottom - box.top,
    };
    const hit: string[] = [];
    for (const card of bandCards) if (touches(box, card.box)) hit.push(card.id);
    if (band.applied && sameIds(hit, band.hit)) return;
    band.applied = true;
    band.hit = hit;
    const next = marqueeSelection(band.base, hit, band.additive);
    if (!sameIds(next, store.selection)) store.setSelection(next);
  }

  function measureCards() {
    bandCards = [];
    if (!groupList) return;
    const dx = window.scrollX;
    const dy = window.scrollY;
    for (const wrapper of groupList.children) {
      const id = (wrapper as HTMLElement).dataset.groupId;
      const card = wrapper.firstElementChild;
      if (!id || !card) continue;
      const r = card.getBoundingClientRect();
      if (!r.width || !r.height) continue;
      bandCards.push({
        id,
        box: { left: r.left + dx, top: r.top + dy, right: r.right + dx, bottom: r.bottom + dy },
      });
    }
  }

  function preventSelect(e: Event) {
    e.preventDefault();
  }

  function stopBand() {
    window.removeEventListener("mousedown", holdSelection, true);
    window.removeEventListener("pointermove", onBandMove, true);
    window.removeEventListener("pointerup", onBandUp, true);
    window.removeEventListener("pointercancel", cancelBand, true);
    window.removeEventListener("keydown", onBandKey, true);
    window.removeEventListener("blur", cancelBand);
    cancelAnimationFrame(bandFrame);
    document.removeEventListener("selectstart", preventSelect, true);
    bandBox = null;
    bandCards = [];
    band = null;
  }

  function swallowClick(e: MouseEvent) {
    e.preventDefault();
    e.stopPropagation();
  }

  function onBandUp(e: PointerEvent) {
    if (!band) return;
    if (band.active) {
      band.client = { x: e.clientX, y: e.clientY };
      updateBand();
      const last = band.hit[band.hit.length - 1];
      if (last) store.setSelection(store.selection, last);
      window.addEventListener("click", swallowClick, { capture: true, once: true });
      setTimeout(() => window.removeEventListener("click", swallowClick, true), 0);
    }
    stopBand();
  }

  function cancelBand() {
    if (band?.active) store.setSelection(band.base);
    stopBand();
  }

  function onBandKey(e: KeyboardEvent) {
    if (e.key !== "Escape" || !band?.active) return;
    e.preventDefault();
    e.stopPropagation();
    cancelBand();
  }

  onMount(() => {
    void store.mount();
    store.startLivePolling();
    void fetchHosts();
    void fetchPolicies(true);
  });

  onDestroy(() => {
    stopBand();
    if (groupsBridge.store === store) groupsBridge.store = null;
    store.destroy();
  });
</script>

<div
  class="groups-page"
  style={showBulkBar
    ? `padding-bottom: calc(${bulkBarHeight}px + 2.5rem + env(safe-area-inset-bottom))`
    : ""}
>
  <PoolStrip names={new Map(store.data.map((g) => [g.id, g.name]))} />
  <PageControls
    actionsClass="group-controls-actions"
    controlsClass="group-controls"
    addLabel={t("Add Group")}
    canSave={store.canSave}
    ready={store.canAdd}
    saveError={saveBlockerText(store.saveBlocker, t)}
    exportLabel={t("Export Config")}
    importLabel={t("Import Config")}
    importAccept=".firc,.mtrickle"
    onAdd={openGroupDialog}
    onExport={exportConfig}
    onImport={importConfig}
    onSave={() => store.saveChanges()}
    saveButtonId="save-changes"
    saveLabel={t("Save Changes")}
  >
    {#snippet search()}
      <Search />
    {/snippet}
    {#snippet lead()}
      <Tooltip value={t(store.anyShownOpen ? "Collapse All" : "Expand All")}>
        <Button
          id="toggle-groups"
          inactive={!store.isAllRendered}
          onclick={() => store.setShownOpen(!store.anyShownOpen)}
        >
          {#if store.anyShownOpen}
            <GroupsCollapse size={22} />
          {:else}
            <GroupsExpand size={22} />
          {/if}
        </Button>
      </Tooltip>
    {/snippet}
  </PageControls>

  <p class="order-hint">
    {t("Rule order sets the priority: top to bottom")}
  </p>

  {#if store.fetchError}
    <Placeholder variant="error" minHeight="auto" subtitle={t("Check connection or try again")}>
      {t("Failed to load groups")}
    </Placeholder>
  {:else if isImportingConfig || isImportingRules || !store.isAllRendered}
    <Placeholder variant="loading" minHeight="auto">
      {t("Loading groups...")}
    </Placeholder>
  {:else if store.noVisibleGroups}
    <Placeholder variant="empty" minHeight="auto">
      {t("No matches found")}
    </Placeholder>
  {:else if store.isEmptyData}
    <Placeholder variant="empty" minHeight="auto" subtitle={t("Create a new group to get started")}>
      {t("No groups yet")}
    </Placeholder>
  {/if}

  <div
    bind:this={groupList}
    class="group-list"
    tabindex="-1"
    class:visible={store.isAllRendered && !isImportingConfig && !isImportingRules}
    style={store.isAllRendered && !isImportingConfig && !isImportingRules ? "" : "display: none;"}
    oninput={store.markDataRevision}
    onchange={store.markDataRevision}
  >
    {#each store.data.slice(0, store.renderGroupsLimit) as group, group_index (group.id)}
      {@const isVisible = !store.searchActive || store.visibilityMap.has(group_index)}

      <div
        class="group-wrapper"
        data-group-id={group.id}
        class:is-hidden={!isVisible}
        use:droppable={{
          data: { group_index, insert: "before" } as GroupDropSlotData,
          scope: "group",
          canDrop: (source: GroupDragData, target: GroupDropSlotData) =>
            source.group_index !== target.group_index,
          onDrop: (source: GroupDragData, target: GroupDropSlotData, edge) =>
            store.handleGroupSlotDrop(source, { ...target, insert: edge }),
        }}
      >
        <div class="group-wrapper-inner">
          <GroupPanel
            {group_index}
            on:importRules={() => openImportRulesModal(group_index)}
            on:devices={() => openDevicesModal(group_index)}
            on:settings={() => openGroupSettings(group_index)}
          />
        </div>
      </div>
    {/each}
  </div>
</div>

<svelte:document onfocusin={trackBulkBarFocus} />
<svelte:window onpointerdowncapture={onBandDown} />

{#if bandBox}
  <div
    class="marquee"
    aria-hidden="true"
    style="left: {bandBox.left}px; top: {bandBox.top}px; width: {bandBox.width}px; height: {bandBox.height}px;"
  ></div>
{/if}

{#if showBulkBar}
  <BulkBar bind:height={bulkBarHeight} />
{/if}

<GroupDialog
  open={groupDialog.open}
  mode={groupDialog.mode}
  group={groupDialog.mode === "edit" && groupDialog.groupIndex !== null
    ? (store.data[groupDialog.groupIndex] ?? null)
    : null}
  serverError={store.groupFieldError &&
  groupDialog.groupIndex !== null &&
  store.data[groupDialog.groupIndex]?.id === store.groupFieldError.group &&
  store.groupFieldError.field.startsWith("resolve")
    ? store.groupFieldError.error
    : null}
  checkError={store.groupFieldError &&
  groupDialog.groupIndex !== null &&
  store.data[groupDialog.groupIndex]?.id === store.groupFieldError.group &&
  store.groupFieldError.field === "check"
    ? store.groupFieldError.error
    : null}
  listsError={store.groupFieldError &&
  groupDialog.groupIndex !== null &&
  store.data[groupDialog.groupIndex]?.id === store.groupFieldError.group &&
  store.groupFieldError.field === "lists.fetchVia"
    ? store.groupFieldError.error
    : null}
  live={groupDialog.mode === "edit" && groupDialog.groupIndex !== null
    ? store.liveOf(store.data[groupDialog.groupIndex]?.id ?? "")
    : undefined}
  on:close={closeGroupDialog}
  on:submit={(event) => handleGroupDialogSubmit(event.detail)}
/>

<ImportRulesDialog
  open={importRulesModal.open}
  group_index={importRulesModal.groupIndex}
  mode={importRulesModal.groupIndex !== null && store.data[importRulesModal.groupIndex]
    ? answerMode(store.data[importRulesModal.groupIndex])
    : "none"}
  on:close={closeImportRulesModal}
  on:import={handleImportRules}
/>

<DevicesDialog
  open={devicesModal.open}
  target={devicesModal.groupIndex === null ? null : (store.data[devicesModal.groupIndex] ?? null)}
  on:close={closeDevicesModal}
/>

<ImportConfigDialog
  open={importConfigModal.open}
  groups={importedGroups}
  oldLists={importedOldLists}
  fileName={importConfigModal.fileName}
  onclose={resetImportConfigModal}
  onimport={handleImportConfig}
/>

<style>
  .order-hint {
    margin: 0 0 0.5rem;
    font-size: 0.8rem;
    color: var(--text-2);
    text-wrap: pretty;
  }

  .group-list {
    min-height: 1px;
    opacity: 0;
    outline: none;
  }

  .group-list.visible {
    opacity: 1;
  }

  .group-wrapper {
    position: relative;
    margin: 1rem 0;
    display: grid;
    grid-template-rows: 1fr;
    opacity: 1;
    transition: none;
  }

  .group-wrapper-inner {
    min-height: 0;
    overflow: hidden;
  }

  .group-wrapper.is-hidden {
    display: none;
  }

  .marquee {
    position: fixed;
    z-index: 50;
    pointer-events: none;
    box-sizing: border-box;
    border: 1px solid color-mix(in oklab, var(--accent) 80%, transparent);
    background: color-mix(in oklab, var(--accent) 16%, transparent);
    border-radius: 2px;
  }
</style>
