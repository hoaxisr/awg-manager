<!-- Адреса правила, которые идут мимо туннеля, и почему. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import type { ShoesState } from './api';
	import { unroutedText } from './errors';

	let { missed, listTitle }: { missed: ShoesState['unrouted']; listTitle: (tag: string) => string } = $props();
</script>

<details>
	<summary>{m.m_shoes_unrouted_some()}</summary>
	<ul>
		{#each missed as u, n (n)}
			<li>
				{#if u.ruleSet !== null}{m.m_shoes_place_list({ title: listTitle(u.ruleSet) })}:{/if}
				{u.ranges.join(', ')}
				{#if u.count > u.ranges.length}{m.m_shoes_and_more({ count: u.count - u.ranges.length })}{/if}
				— {unroutedText(u)}
			</li>
		{/each}
	</ul>
</details>

<style>
	details {
		margin-top: 4px;
		font-size: 13px;
	}

	summary {
		width: fit-content;
		color: var(--color-warning);
		cursor: pointer;
	}

	ul {
		margin: 4px 0 0;
		padding-left: 18px;
		list-style: disc;
		color: var(--color-text-secondary);
	}
</style>
