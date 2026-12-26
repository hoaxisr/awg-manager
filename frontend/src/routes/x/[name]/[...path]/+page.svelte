<!-- Страница стороннего компонента: код автора в документе панели (panel.md B25–B28, B39). -->
<script lang="ts">
	import { untrack } from 'svelte';
	import { page } from '$app/state';
	import { PageContainer, PageHeader, PageProblem } from '$lib/components/layout';
	import { Button, ConfirmModal, LeaveGuard } from '$lib/components/ui';
	import { locale, m } from '$lib/i18n';
	import { mountThirdParty, type Header, type Mounted, type Problem, type Question } from '$lib/shell/thirdParty';
	import '$lib/shell/elements/index.svelte';
	import ThirdPartyFailed from '$lib/shell/ThirdPartyFailed.svelte';
	import { modules } from '$lib/stores/modules';
	import { UPDATES_HREF } from '$lib/utils/settingsLink';

	const name = $derived(page.params.name ?? '');
	const row = $derived($modules.data?.find((r) => r.name === name));
	const entry = $derived(row?.entry);
	const title = $derived(row?.title[locale.current] ?? name);

	/** То, что назвала страница автора; снята она — снято и это. */
	let header = $state.raw<Header>({});
	let unsaved = $state(false);
	let question = $state.raw<Question & { answer: (yes: boolean) => void }>();
	const heading = $derived(header.title || title);

	/** В адресе бандла — версия: отказ прежней к новой не относится. */
	let failed = $state.raw<Problem & { entry: string }>();
	let mounted: Mounted | undefined;

	function reply(yes: boolean) {
		question?.answer(yes);
		question = undefined;
	}

	/** Второй вопрос отвечает на первый отказом: окно одно. */
	function ask(next: Question): Promise<boolean> {
		reply(false);
		return new Promise((answer) => (question = { ...next, answer }));
	}

	function show(entry: string) {
		return (target: HTMLElement) => {
			// Адрес не отслеживается: о его смене страница узнаёт сама (onPath) и не снимается.
			const pathname = untrack(() => page.url.pathname);
			const current = mountThirdParty(target, {
				name,
				entry,
				locale: locale.current,
				pathname,
				onfail: (problem) => (failed = { ...problem, entry }),
				onheader: (next) => (header = next),
				onunsaved: (flag) => (unsaved = flag),
				onask: ask,
			});
			mounted = current;
			return () => {
				current.unmount();
				header = {};
				unsaved = false;
				reply(false);
			};
		};
	}

	$effect(() => {
		const { pathname } = page.url;
		untrack(() => mounted?.moved(pathname));
	});
</script>

<svelte:head>{#if row?.source !== 'catalog'}<title>{heading} - AWG Manager</title>{/if}</svelte:head>

<LeaveGuard dirty={unsaved} text={m.third_page_unsaved()} ondiscard={() => (unsaved = false)} />
{#if question}
	<ConfirmModal
		open
		title={question.title}
		message={question.text}
		confirmLabel={question.confirmLabel}
		variant={question.danger ? 'danger' : 'primary'}
		onConfirm={() => reply(true)}
		onClose={() => reply(false)}
	/>
{/if}

{#if row?.source === 'catalog'}
	<!-- Свой адрес у компонентов выпуска другой. -->
	<PageProblem status={404} />
{:else if !entry}
	<PageContainer width="narrow">
		<PageHeader {title} />
		<p class="none">{m.third_page_none()}</p>
		<a class="kv-link" href={UPDATES_HREF}>{m.nav_item_updates()}</a>
	</PageContainer>
{:else if failed?.entry === entry}
	<ThirdPartyFailed {title} problem={failed} />
{:else}
	<PageContainer>
		<PageHeader title={heading} backTo={header.back} actions={header.actions?.length ? actions : undefined} />
		<!-- Каждый раз новый контейнер: на прежнем мог остаться, например, shadow root. -->
		{#key `${entry} ${locale.current}`}
			<div data-module={name} {@attach show(entry)}></div>
		{/key}
	</PageContainer>
{/if}

{#snippet actions()}
	{#each header.actions ?? [] as action, i (i)}
		<Button
			variant={action.kind === 'danger' ? 'outline-danger' : (action.kind ?? 'secondary')}
			size="md"
			disabled={action.disabled}
			onclick={action.onClick}
		>
			{action.label}
		</Button>
	{/each}
{/snippet}

<style>
	.none {
		margin: 0 0 12px;
	}
</style>
