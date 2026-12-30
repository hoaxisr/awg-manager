<!-- Верхняя строка страницы движка: выключатель, состояние и, справа, своё у каждого. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { Badge, Toggle } from '$lib/components/ui';

	interface Props {
		on: boolean;
		/** Рядом с выключателем. */
		title: string;
		/** Имя выключателя: что включается. */
		label: string;
		badge?: { state: 'ok' | 'off' | 'warn' | 'err'; text: string };
		/** Включается или выключается. */
		busy?: boolean;
		locked?: boolean;
		/** Включено ли — неизвестно. */
		mixed?: boolean;
		ontoggle: (on: boolean) => void;
		/** Перед выключателем: значок того, что включают. */
		lead?: Snippet;
		children?: Snippet;
	}

	let { on, title, label, badge, busy = false, locked = false, mixed = false, ontoggle, lead, children }: Props = $props();
</script>

<div class="bar">
	<div class="state" role="status">
		{@render lead?.()}
		<Toggle size="sm" spinner="overlay" controlled checked={on} {mixed} loading={busy} disabled={locked} ariaLabel={label} onchange={ontoggle} />
		<b>{title}</b>
		{#if badge}<Badge state={badge.state}>{badge.text}</Badge>{/if}
	</div>
	{@render children?.()}
</div>

<style>
	.bar,
	.state {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
	}

	.bar {
		justify-content: space-between;
		gap: 8px 12px;
	}

	.state {
		gap: 12px;
		font-size: 16px;
	}

	b {
		font-weight: 500;
	}
</style>
