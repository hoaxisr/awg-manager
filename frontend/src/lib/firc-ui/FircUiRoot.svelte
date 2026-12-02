<!-- awgm: корень копии вместо App.svelte + AppLayout.svelte mt-c: без входа,
     шапки и истории браузера; вкладки — canonical Tabs панели. -->
<script lang="ts">
  import "./app.css";
  import "./awgm-tokens.css";

  import { BitsConfig } from "bits-ui";
  import { untrack } from "svelte";

  import Tabs from "$lib/components/ui/Tabs.svelte";
  import { notifications } from "$lib/stores/notifications";

  import ConfirmDialog from "./components/feedback/ConfirmDialog.svelte";
  import Overlay from "./components/feedback/Overlay.svelte";
  import DnsProxyWarning from "./components/DnsProxyWarning.svelte";
  import { dnsProxy, loadDnsProxy } from "./data/dns-proxy.svelte";
  import { groupsBridge } from "./data/groups-bridge.svelte";
  import { fetchInterfaces } from "./data/interfaces.svelte";
  import { journalFocus } from "./data/journal-focus.svelte";
  import { t } from "./data/locale.svelte";
  import { tabRequest } from "./data/tab-request.svelte";
  import TooltipLayer from "./lib/tooltip/TooltipLayer.svelte";
  import GroupsView from "./modules/groups/GroupsView.svelte";
  import JournalView from "./modules/logs/JournalView.svelte";
  import RestartOverlay from "./modules/settings/RestartOverlay.svelte";
  import { settings } from "./modules/settings/settings.svelte";
  import SettingsView from "./modules/settings/SettingsView.svelte";
  import TunnelsView from "./modules/tunnels/TunnelsView.svelte";

  import { dnsPollMs } from "./modules/settings/dns-proxy";
  import type { JournalView as JournalViewId } from "./utils/tab-path";

  type TabId = "groups" | "tunnels" | "logs" | "settings";

  let { tab = $bindable<TabId>("groups"), tabs }: { tab?: TabId; tabs: readonly TabId[] } = $props();

  const TITLES: Record<TabId, string> = {
    groups: "Groups",
    tunnels: "Tunnels",
    logs: "Journal",
    settings: "Settings",
  };
  const tabItems = $derived(tabs.map((id) => ({ id, label: t(TITLES[id]) })));
  let journalView = $state<JournalViewId>("events");
  // Плавающие слои копии (порталы bits-ui, оверлеи, подсказки, dnd-плашка) — в
  // свой слой: в body нет токенов копии, а внутри страницы z-index mt-c (15–51)
  // проигрывает вкладкам (41) и шапке (80) панели. Слой — на уровне её модалок.
  // Компоненты mt-c без портала (GenericDialog, DropdownMenu) обёрнуты в него
  // правкой awgm:, иначе рисуются на месте, под вкладками панели.
  const LAYER = ".firc-ui-layer";

  const show = (id: TabId) => {
    if (tabs.includes(id)) tab = id;
  };

  $effect(() => {
    void fetchInterfaces();
  });

  $effect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    let stopped = false;
    const tick = async () => {
      await loadDnsProxy();
      if (!stopped) timer = setTimeout(() => void tick(), dnsPollMs(dnsProxy.state));
    };
    void tick();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  });

  // Тосты mt-c → уведомления панели: в панели один вид уведомлений.
  $effect(() => {
    const onToast = (e: Event) => {
      const { content, type } = (e as CustomEvent<{ content: string; type: "success" | "error" | "info" | "warning" }>).detail;
      notifications[type](content);
    };
    window.addEventListener("toast", onToast);
    return () => window.removeEventListener("toast", onToast);
  });

  let seenFocus = untrack(() => journalFocus.request?.seq ?? 0);
  $effect(() => {
    const request = journalFocus.request;
    if (!request || request.seq <= seenFocus) return;
    seenFocus = request.seq;
    show("logs");
  });

  let seenTab = untrack(() => tabRequest.request?.seq ?? 0);
  $effect(() => {
    const request = tabRequest.request;
    if (!request || request.seq <= seenTab) return;
    seenTab = request.seq;
    show(request.tab);
    if (request.tab === "logs" && request.view) journalView = request.view;
    if (request.tab === "groups" && groupsBridge.store) groupsBridge.store.searchValue = request.search;
  });
</script>

<div class="firc-ui">
  <div class="firc-ui-layer">
    <Overlay />
    {#if settings.overlay}
      <RestartOverlay />
    {/if}
    <TooltipLayer />
  </div>
<BitsConfig defaultPortalTo={LAYER}>
  <ConfirmDialog />
  <DnsProxyWarning />

  {#if tabs.length > 1}
    <Tabs tabs={tabItems} active={tab} onchange={(id) => show(id as TabId)} />
  {/if}

  {#if tab === "groups"}
    <GroupsView />
  {:else if tab === "tunnels"}
    <TunnelsView active />
  {:else if tab === "logs"}
    <JournalView active bind:view={journalView} />
  {:else if tab === "settings"}
    <SettingsView active />
  {/if}

</BitsConfig>
</div>
