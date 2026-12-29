<!-- Нужное редко — под «Показать дополнительные настройки». -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { ChevronDown, ChevronUp } from 'lucide-svelte';
	import { Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';

	interface Props {
		/** Внутри не обычное или ошибка: раздел открывается сам и не прячется. */
		force?: boolean;
		children: Snippet;
	}

	let { force = false, children }: Props = $props();

	let open = $state(false);
	// Вернувшееся к обычному значение не захлопывает раздел посреди ввода.
	$effect.pre(() => {
		if (force) open = true;
	});
</script>

{#if !force}
	<div>
		<Button variant="link" class="editor-more" ariaExpanded={open} onclick={() => (open = !open)}>
			{open ? m.m_more_hide() : m.m_more_show()}
			{#if open}<ChevronUp size={16} aria-hidden="true" />{:else}<ChevronDown size={16} aria-hidden="true" />{/if}
		</Button>
	</div>
{/if}
{#if open || force}{@render children()}{/if}
