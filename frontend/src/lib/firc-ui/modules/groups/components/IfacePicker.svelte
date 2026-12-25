<script lang="ts">
  import Select from "../../../components/ui/Select.svelte";
  import Tooltip from "../../../components/ui/Tooltip.svelte";
  import { interfaces } from "../../../data/interfaces.svelte";
  import { locale, t } from "../../../data/locale.svelte";
  import IfaceCircle from "./IfaceCircle.svelte";

  import {
    BLACKHOLE,
    BLOCK,
    DNS,
    groupChoices,
    HOSTS,
    ifaceTitle,
    isSynthetic,
    moreText,
    type IfaceItem,
  } from "../../../data/iface-choices";
  import { checkBadge } from "../check-url";
  import {
    backupNote,
    backupText,
    canBackup,
    chainLabel,
    entryNumber,
    ifaceList,
    ifaceValue,
    toggleEntry,
  } from "../iface-list";
  import { clockMinutes, type GroupLive } from "../live-state";

  type Props = {
    value: string | string[];
    live?: GroupLive;
    unsaved?: boolean;
    closed: "active" | "chain";
    offset?: number;
    class?: string;
  };

  let {
    value = $bindable(),
    live,
    unsaved = false,
    closed,
    offset,
    class: className,
  }: Props = $props();

  let list = $derived(ifaceList({ interface: value }));
  let choices = $derived(groupChoices(interfaces.list, list));
  const MORE = "__more__";
  let opened = $state<boolean | null>(null);
  let expanded = $derived(opened ?? choices.expanded);
  let picking = $derived(!list.some(isSynthetic));
  let tagged = $derived(
    closed === "active" && !unsaved && list.length > 1 ? live?.active : undefined,
  );
  function option(item: IfaceItem, extra: Record<string, unknown> = {}) {
    const { title, sub } = ifaceTitle(item);
    return {
      value: item.id,
      label: title,
      description: sub,
      mono: true,
      ...(item.id === tagged ? { tag: t("active") } : {}),
      ...(picking && !isSynthetic(item.id) ? { stay: () => toggle(item.id) } : {}),
      ...(interfaces.list.some((i) => i.id === item.id)
        ? {}
        : {
            missing: true,
            tag: t("not on the router"),
            remove:
              list.length > 1
                ? { label: t("Remove from the list"), run: () => toggle(item.id) }
                : undefined,
          }),
      ariaDescription: canBackup(list, item.id)
        ? t("Enter — add to the list or remove")
        : undefined,
      ...extra,
    };
  }
  let options = $derived([
    ...choices.head.map((item) => option(item)),
    ...(choices.blackhole
      ? [
          option(choices.blackhole, {
            label: t("Block"),
            description: undefined,
            subline: t("route nowhere: connections are refused"),
            danger: true,
            separator: true,
          }),
        ]
      : []),
    ...(choices.block
      ? [
          option(choices.block, {
            label: t("Block by DNS"),
            description: undefined,
            subline: t("answer the names ourselves, route nowhere"),
            warn: true,
            separator: !choices.blackhole,
          }),
        ]
      : []),
    ...(choices.dns
      ? [
          option(choices.dns, {
            label: t("DNS only"),
            description: undefined,
            subline: t("resolve through the group's DNS, route nothing"),
            separator: !choices.blackhole && !choices.block,
          }),
        ]
      : []),
    ...(choices.hosts
      ? [
          option(choices.hosts, {
            label: t("Own DNS answers"),
            description: undefined,
            subline: t("answer the names from the rules, route nothing"),
            separator: !choices.blackhole && !choices.block && !choices.dns,
          }),
        ]
      : []),
    ...(choices.rest.length > 0
      ? [
          {
            value: MORE,
            label: moreText(choices.rest.length, locale.current, t),
            separator: true,
            expanded,
            toggle: () => (opened = !expanded),
          },
        ]
      : []),
    ...choices.rest.map((item) =>
      option(item, {
        hidden: !expanded,
        tag: item.role === "wan" ? t("provider") : undefined,
      }),
    ),
  ]);
  let anyCircle = $derived(options.some((o) => o.value !== MORE && canBackup(list, o.value)));
  let chain = $derived(closed === "chain" && list.length > 1);
  let note = $derived(closed === "active" && !unsaved ? backupNote(list, live) : null);
  let shown = $derived(
    closed === "active" && !unsaved && list[0] !== DNS && list[0] !== HOSTS
      ? (live?.active ?? list[0])
      : list[0],
  );
  let shownBadge = $derived(
    closed === "active" && !unsaved && !chain ? checkBadge(checkOf(shown), t) : null,
  );

  function toggle(id: string) {
    value = ifaceValue(toggleEntry(list, id));
  }

  function checkOf(id: string) {
    return live?.interfaces?.find((s) => s.name === id)?.check;
  }

  function stateOf(id: string) {
    return live?.interfaces?.find((s) => s.name === id)?.state ?? "unknown";
  }
</script>

{#snippet lead(option: { value: string })}
  {@const n = entryNumber(list, option.value)}
  {#if option.value === MORE}{:else if canBackup(list, option.value)}
    <IfaceCircle id={option.value} {n} ontoggle={toggle} />
  {:else if anyCircle}
    <span class="iface-gap"></span>
  {/if}
  {#if option.value === MORE}{:else if option.value === BLACKHOLE}
    <span class="iface-ring"></span>
  {:else if option.value === BLOCK}
    <span class="iface-ring square"></span>
  {:else if option.value === DNS}
    <span class="iface-ring dns"></span>
  {:else if option.value === HOSTS}
    <span class="iface-ring hosts"></span>
  {:else}
    {@const check = checkOf(option.value)}
    <span
      class="iface-dot"
      data-state={stateOf(option.value)}
      title={check === "opens" ? t("Opens through this interface") : undefined}
    ></span>
    {@const badge = checkBadge(check, t)}
    {#if badge}
      <span class="check-tag" data-tone={badge.tone} data-check title={badge.title}
        >{badge.text}</span
      >
    {/if}
  {/if}
{/snippet}

{#snippet closedValue()}
  {#if chain}
    <span title={chainLabel(list)}
      >{list[0]} <span class="iface-chain">→ {chainLabel(list.slice(1))}</span></span
    >
  {:else}
    {options.find((o) => o.value === shown)?.label ?? shown}
    {#if shownBadge}
      <span
        class="check-tag closed-tag"
        data-tone={shownBadge.tone}
        data-check
        title={shownBadge.title || undefined}>{shownBadge.text}</span
      >
    {/if}
    {#if note}
      {@const text = backupText(note, t, clockMinutes)}
      <span class="iface-note">
        <Tooltip value={text}>
          <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
          <span class="iface-amber" role="img" tabindex="0" aria-label={text}></span>
        </Tooltip>
      </span>
    {/if}
  {/if}
{/snippet}

{#snippet footer()}
  <div class="iface-foot">
    <div class="iface-footer">{t("1 — first, 2–4 — backups in order")}</div>
  </div>
{/snippet}

<Select
  {options}
  bind:selected={
    () => list[0],
    (v: string) => {
      if (v && v !== MORE && options.some((o) => o.value === v)) value = v;
    }
  }
  {shown}
  showSelectedDescription={!chain}
  {lead}
  closed={chain || note || shownBadge ? closedValue : undefined}
  footer={anyCircle ? footer : undefined}
  onOpenChange={(open: boolean) => {
    if (open) opened = null;
  }}
  sideOffset={offset}
  class={className}
/>

<style>
  :global([data-select-content]:has(.iface-dot)) {
    max-height: min(24rem, var(--bits-select-content-available-height, 24rem));
  }

  .iface-dot {
    width: 7px;
    height: 7px;
    margin-right: 0.3rem;
    border-radius: 50%;
    flex: none;
    background: #666;
  }
  .check-tag {
    margin-right: 0.35rem;
    padding: 0 0.3rem;
    border-radius: 0.3rem;
    font-size: 0.7rem;
    line-height: 1.2;
    flex: none;
    color: var(--text-2);
    background: var(--bg-light-extra);
  }
  .closed-tag {
    margin: 0 0 0 0.35rem;
    vertical-align: middle;
  }
  .check-tag[data-tone="red"] {
    color: var(--red);
    background: color-mix(in srgb, var(--red) 15%, transparent);
  }
  .iface-dot[data-state="alive"] {
    background: var(--green);
  }
  .iface-dot[data-state="dead"] {
    background: var(--red);
  }

  .iface-ring {
    width: 7px;
    height: 7px;
    margin-right: 0.3rem;
    box-sizing: border-box;
    border-radius: 50%;
    flex: none;
    border: 1.5px solid var(--danger);
  }

  .iface-ring.square {
    border-radius: 1px;
    border-color: var(--orange);
  }

  .iface-ring.dns {
    border-radius: 50%;
    border-color: var(--text-2);
    border-style: dashed;
  }

  .iface-ring.hosts {
    border-radius: 1px;
    border-color: var(--accent);
    border-style: dashed;
  }

  .iface-foot {
    margin-top: 0.1rem;
    padding: 0.35rem 0.35rem 0.1rem;
    border-top: 1px solid var(--bg-light-extra);
    color: var(--text-2);
    font-size: 11px;
    line-height: 1.35;
    white-space: normal;
  }

  .iface-note {
    display: inline-flex;
    margin-left: 0.35rem;
    vertical-align: middle;
  }

  .iface-amber {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--orange);
  }

  .iface-chain {
    color: var(--text-2);
  }
</style>
