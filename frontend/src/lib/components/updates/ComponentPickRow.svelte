<!-- Строка окна набора: название раскрывает описание, справа — что будет с компонентом, и галочка. -->
<script lang="ts">
	import { ChevronDown } from 'lucide-svelte';
	import { Checkbox } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { formatBytes } from '$lib/utils/format';
	import type { PickItem } from './view';

	interface Props {
		item: PickItem;
		/** Что ещё случится, если его поставить. */
		note?: string;
		ontoggle: (on: boolean) => void;
	}

	let { item, note, ontoggle }: Props = $props();

	let open = $state(false);

	const MARK: Record<PickItem['mark'], () => string> = {
		installed: m.components_mark_installed,
		absent: m.components_mark_absent,
		willInstall: m.components_mark_will_install,
		willRemove: m.components_mark_will_remove,
	};
</script>

<div class="pick">
	<button type="button" class="name" aria-expanded={open} onclick={() => (open = !open)}>
		<ChevronDown size={14} aria-hidden="true" />
		<span>{item.title}</span>
	</button>
	<span class="fate fate-{item.mark}">{MARK[item.mark]()}</span>
	<!-- `checked` ведёт окно: отметка может потянуть за собой другие строки. -->
	<Checkbox label={item.title} hideLabel checked={item.checked} disabled={item.blocked !== null} onchange={ontoggle} />
	{#if item.blocked}<p class="about">{item.blocked}</p>{/if}
	{#if note}<p class="about">{note}</p>{/if}
	{#if open}
		<p class="about">
			<!-- Описания в манифестах — строка таблицы, без точки; здесь за ними идёт предложение. -->
			{item.description.replace(/[^.!?…]$/, '$&.')}
			{#if item.diskBytes !== null}{m.components_takes({ size: formatBytes(item.diskBytes, 1) })}{/if}
		</p>
	{/if}
</div>

<style>
	.pick {
		display: grid;
		grid-template-columns: minmax(0, 1fr) auto 18px;
		align-items: center;
		gap: 0 12px;
		padding: 10px 12px;
		border-bottom: 1px solid var(--color-border);
		font-size: 14px;
	}

	.name {
		display: flex;
		align-items: center;
		gap: 8px;
		min-width: 0;
		padding: 0;
		border: 0;
		background: none;
		font: inherit;
		text-align: left;
		color: var(--color-text-primary);
		cursor: pointer;
	}

	.name span {
		min-width: 0;
		overflow-wrap: anywhere;
	}

	.name:focus-visible {
		outline: 2px solid var(--color-accent);
		outline-offset: 2px;
	}

	.name :global(svg) {
		flex-shrink: 0;
		color: var(--color-text-muted);
	}

	.name[aria-expanded='true'] :global(svg) {
		transform: rotate(180deg);
	}

	/* Не `.mark`: это имя занято общим стилем Skeleton. */
	.fate {
		font-size: 13px;
		color: var(--color-text-muted);
	}

	.fate-willInstall {
		color: var(--color-success);
	}

	.fate-willRemove {
		color: var(--color-error);
	}

	.about {
		grid-column: 1 / -1;
		margin: 6px 0 0 22px;
		font-size: 13px;
		color: var(--color-text-muted);
		overflow-wrap: anywhere;
	}
</style>
