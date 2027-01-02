<!-- Страница компонента из его бандла: код автора в документе панели (panel.md B25–B28, B39). -->
<script lang="ts">
	import { untrack } from 'svelte';
	import { beforeNavigate } from '$app/navigation';
	import { page } from '$app/state';
	import { PageContainer, PageHeader } from '$lib/components/layout';
	import { menuTitle } from '$lib/components/layout/menuTitle.svelte';
	import { Button, ConfirmModal, LeaveGuard } from '$lib/components/ui';
	import { locale, m } from '$lib/i18n';
	import { modules } from '$lib/stores/modules';
	import { UPDATES_HREF } from '$lib/utils/settingsLink';
	import { entryOf } from './entry';
	import { mountThirdParty, type Header, type Mounted, type Problem, type Question } from './thirdParty';
	import './elements/index.svelte';
	import ThirdPartyFailed from './ThirdPartyFailed.svelte';

	interface Props {
		name: string;
		/** Адрес, под которым живут все страницы компонента. */
		base: string;
	}

	let { name, base }: Props = $props();

	const row = $derived($modules.data?.find((r) => r.name === name));
	const entry = $derived(row && entryOf(row));
	/** Компонент выпуска рисует страницу целиком, у стороннего отступы и заголовок — от панели. */
	const whole = $derived(!name.startsWith('x-'));
	const title = $derived(row?.title[locale.current] ?? name);

	/** То, что назвала страница автора; снята она — снято и это. */
	let header = $state.raw<Header>({});
	let unsaved = $state(false);
	let question = $state.raw<Question & { answer: (yes: boolean) => void }>();
	const heading = $derived(header.title || title);

	/** В адресе бандла — версия: отказ прежней к новой не относится. */
	let failed = $state.raw<Problem & { entry: string }>();
	let mounted: Mounted | undefined;
	/** Меняется, когда страницу надо открыть заново. */
	let opening = $state(0);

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
		return (target: HTMLElement) =>
			// Ни адрес, ни язык не отслеживаются: о смене страница узнаёт сама и не снимается.
			untrack(() => {
				const current = mountThirdParty(target, {
					name,
					base,
					entry,
					locale: locale.current,
					title: () => menuTitle() || title,
					url: page.url,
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
			});
	}

	$effect(() => {
		const { url } = page;
		untrack(() => mounted?.moved(url));
	});

	let spoken = locale.current;
	$effect(() => {
		const next = locale.current;
		if (next === spoken) return;
		spoken = next;
		untrack(() => {
			if (!mounted?.translated(next)) opening++;
		});
	});

	beforeNavigate((nav) =>
		mounted?.leaving({
			to: nav.to?.url ?? null,
			delta: nav.type === 'popstate' ? nav.delta : undefined,
			unload: nav.willUnload,
			cancel: nav.cancel,
		}),
	);
</script>

<svelte:head>{#if !whole || !entry || failed}<title>{heading} - AWG Manager</title>{/if}</svelte:head>

<LeaveGuard within={base} dirty={unsaved} text={m.third_page_unsaved()} ondiscard={() => (unsaved = false)} />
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

{#if !entry}
	<PageContainer width="narrow">
		<PageHeader {title} />
		<p class="none">{m.third_page_none()}</p>
		<a class="kv-link" href={UPDATES_HREF}>{m.nav_item_updates()}</a>
	</PageContainer>
{:else if failed?.entry === entry}
	<ThirdPartyFailed {title} problem={failed} />
{:else if whole}
	{@render content(entry)}
{:else}
	<PageContainer>
		<PageHeader title={heading} backTo={header.back} actions={header.actions?.length ? actions : undefined} />
		{@render content(entry)}
	</PageContainer>
{/if}

{#snippet content(entry: string)}
	<!-- Каждый раз новый контейнер: на прежнем мог остаться, например, shadow root. -->
	{#key `${entry} ${opening}`}
		<div class:whole data-module={name} {@attach show(entry)}></div>
	{/key}
{/snippet}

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

	/* Содержимое стоит в панели так, как стояла бы её собственная страница. */
	.whole {
		display: contents;
	}
</style>
