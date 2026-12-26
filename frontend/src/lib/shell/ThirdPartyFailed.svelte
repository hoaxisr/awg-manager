<!-- Страница стороннего компонента не открылась (panel.md B28): остальная панель работает. -->
<script lang="ts">
	import { PageContainer, PageHeader } from '$lib/components/layout';
	import { Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { Problem } from './thirdParty';

	let { title, problem }: { title: string; problem: Problem } = $props();

	const reason = $derived({ load: m.third_page_load, export: m.third_page_export, mount: m.third_page_mount }[problem.kind]());
</script>

<PageContainer width="narrow">
	<PageHeader {title} />
	<div role="alert">
		<p>{m.page_broken()}: {reason}</p>
		{#if problem.error !== undefined}
			<details>
				<summary>{m.failure_details()}</summary>
				{String(problem.error)}
			</details>
		{/if}
	</div>
	<!-- Только перезагрузка: неудачный импорт браузер помнит до неё. -->
	<Button variant="primary" size="md" onclick={() => location.reload()}>{m.page_reload()}</Button>
</PageContainer>

<style>
	div {
		margin-bottom: 16px;
		overflow-wrap: anywhere;
	}

	p {
		margin: 0;
	}

	details {
		margin-top: 8px;
		font-size: 13px;
		color: var(--color-text-secondary);
	}

	summary {
		cursor: pointer;
	}
</style>
