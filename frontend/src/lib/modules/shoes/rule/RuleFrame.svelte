<!-- Вид правила: «назад», заголовок, содержимое и «Готово»/«Отмена». -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { PageHeader } from '$lib/components/layout';
	import IconStack from '$lib/components/routing/IconStack.svelte';
	import { BackLink, Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';

	interface Props {
		title: string;
		description?: string;
		/** Значки перед заголовком. */
		icons?: string[];
		ready: boolean;
		/** Чего не хватает «Готово». */
		why: string;
		ondone: () => void;
		oncancel: () => void;
		/** В конце строки кнопок. */
		extra?: Snippet;
		children: Snippet;
	}

	let { title, description, icons, ready, why, ondone, oncancel, extra, children }: Props = $props();
</script>

<div class="back" data-sveltekit-noscroll><BackLink href="/engine/shoes" label={m.nav_item_engine()} /></div>
{#if icons}
	<PageHeader {title} {description} autofocus>
		{#snippet lead()}<IconStack names={icons} fit />{/snippet}
	</PageHeader>
{:else}
	<PageHeader {title} {description} autofocus />
{/if}

{@render children()}

<div class="kv-actions foot">
	<Button size="md" variant="primary" disabled={!ready} onclick={ondone}>{m.common_done()}</Button>
	<Button size="md" onclick={oncancel}>{m.common_cancel()}</Button>
	{#if why}<span class="why" role="status">{why}</span>{/if}
	{#if extra}<span class="extra">{@render extra()}</span>{/if}
</div>

<style>
	.back {
		margin: 0 0 6px -10px;
	}

	.foot {
		margin-top: 18px;
	}

	.why {
		font-size: 13px;
		color: var(--color-text-muted);
	}

	.extra {
		margin-left: auto;
	}
</style>
