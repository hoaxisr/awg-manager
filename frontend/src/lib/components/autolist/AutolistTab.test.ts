import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import AutolistTab from './AutolistTab.svelte';
import { m } from '$lib/i18n';
import { locale } from '$lib/i18n';
import { api } from '$lib/api/client';
import { awgTags as awgTagStore } from '$lib/stores/awgTags';
import { autolistStatus } from '$lib/stores/autolist';
import { notifications } from '$lib/stores/notifications';
import type {
	AWGTagInfo,
	AutolistCandidate,
	AutolistConfig,
	AutolistHistoryEntry,
	AutolistStatus,
	RouterInterface,
	SingboxTunnel,
} from '$lib/types';

/** Мок ответа GET /singbox/subscriptions — только то, что читает компонент. */
function subscription(overrides: Partial<{ label: string; proxyIndex: number; enabled: boolean }> = {}) {
	return {
		id: 'sub-1',
		label: 'Provider',
		url: 'https://example.com/sub',
		proxyIndex: 0,
		enabled: true,
		...overrides,
	};
}

function candidate(overrides: Partial<AutolistCandidate> = {}): AutolistCandidate {
	return {
		id: 'domain|example.com|tcp|443',
		target: { domain: 'example.com', host: 'www.example.com', ip: '93.184.216.34', network: 'tcp', port: 443 },
		reason: 'tcp-rst',
		state: 'waiting',
		firstAt: new Date().toISOString(),
		lastAt: new Date().toISOString(),
		coverage: { covered: false, durationMs: 12 },
		direct: { verdict: 'blocked', bytes: 0, durationMs: 5001, detail: 'curl: (28) Connection timed out' },
		wan: { verdict: 'reachable', bytes: 892, durationMs: 420 },
		tunnel: { verdict: 'reachable', bytes: 1204, durationMs: 610 },
		targetInterface: 'nwg0',
		targetOutbound: 'nwg',
		correlationID: 'c0007',
		...overrides,
	};
}

const runningStatus: AutolistStatus = {
	running: true,
	installed: true,
	enabled: true,
	captureActive: true,
	capturePaused: false,
	protocols: ['tcp/443', 'dns/53'],
	targetInterface: 'nwg0',
	targetOutbound: 'nwg',
	resolveVia: '',
	lastWAN: { verdict: 'reachable', durationMs: 410, checkedAt: new Date().toISOString() },
	activeChecks: 1,
	queuedChecks: 2,
	addsUsedHour: 3,
	addsLimit: 50,
};

const emptyPage = { items: [], total: 0, hasMore: false };

/** Мок /list: active-страница — ожидающие кандидаты, added-страница — добавленные. */
function mockCandidateList(cands: AutolistCandidate[], added: AutolistCandidate[] = []) {
	vi.spyOn(api, 'listAutolist').mockImplementation(async (kind, opts) =>
		kind === 'history'
			? emptyPage
			: opts?.state === 'added'
				? { items: added, total: added.length, hasMore: false }
				: { items: cands, total: cands.length, hasMore: false },
	);
}

/** Мок /list для вкладки истории. */
function mockHistoryList(entries: AutolistHistoryEntry[]) {
	vi.spyOn(api, 'listAutolist').mockImplementation(async (kind) =>
		kind === 'history' ? { items: entries, total: entries.length, hasMore: false } : emptyPage,
	);
}

const fullConfig: AutolistConfig = {
	autoAdd: false,
	targetInterface: 'nwg0',
	resolveVia: '',
	wanCheckUrl: 'https://ya.ru/robots.txt',
	wanMonitorEnabled: false,
	tunnelProbe: true,
	excludeDomains: [],
	excludeRuleSets: [],
	udpEnabled: false,
	journalDebug: false,
	addsPerHour: 50,
};

const emptyResources = () => {
	vi.spyOn(api, 'getAllInterfaces').mockResolvedValue([]);
	vi.spyOn(api, 'singboxRouterListDNSServers').mockResolvedValue([]);
	vi.spyOn(api, 'singboxRouterGetDNSGlobals').mockResolvedValue({ final: 'dns-final', strategy: 'prefer_ipv4' });
	vi.spyOn(api, 'singboxRouterListRuleSets').mockResolvedValue([]);
	vi.spyOn(api, 'teardownAutolistObjects').mockResolvedValue({ backupSaved: true });
	// Recheck-модалка зовёт API только при открытии; null = «карточка исчезла».
	vi.spyOn(api, 'recheckAutolistCandidate').mockResolvedValue(null);
	emptyTunnelCatalog();
};

/** Каталог туннелей пуст: сами источники задаёт тест. */
const emptyTunnelCatalog = () => {
	vi.spyOn(api, 'getAWGTags').mockResolvedValue([]);
	vi.spyOn(api, 'getAWGOutboundInterfaces').mockResolvedValue([]);
	vi.spyOn(api, 'singboxListTunnels').mockResolvedValue([]);
	vi.spyOn(api, 'listSubscriptions').mockResolvedValue([]);
};

/** Только DNS-ресурсы пусты: список интерфейсов задаёт сам тест. */
const emptyDnsResources = () => {
	vi.spyOn(api, 'singboxRouterListDNSServers').mockResolvedValue([]);
	vi.spyOn(api, 'singboxRouterGetDNSGlobals').mockResolvedValue({ final: 'dns-final', strategy: 'prefer_ipv4' });
	vi.spyOn(api, 'singboxRouterListRuleSets').mockResolvedValue([]);
	emptyTunnelCatalog();
};

/** Только каталог интерфейсов пуст: DNS-серверы задаёт сам тест. */
const emptyInterfaceResources = () => {
	vi.spyOn(api, 'getAllInterfaces').mockResolvedValue([]);
	vi.spyOn(api, 'singboxRouterListRuleSets').mockResolvedValue([]);
	emptyTunnelCatalog();
};

/** Tab buttons carry a badge count in their accessible name — match by prefix. */
function regexEscape(s: string): string {
	return s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

/** Заголовок модалки повторной проверки: «Повторная проверка — <домен>». */
function recheckTitle(domain: string): string {
	return `${m.autolist_recheck_title()} — ${domain}`;
}

beforeEach(() => {
	vi.stubGlobal('ResizeObserver', class {
		observe() {}
		disconnect() {}
	});
	vi.spyOn(notifications, 'success').mockImplementation(() => '');
	vi.spyOn(notifications, 'error').mockImplementation(() => '');
	vi.spyOn(notifications, 'warning').mockImplementation(() => '');
	vi.spyOn(notifications, 'info').mockImplementation(() => '');
	// /status больше не несёт списки: по умолчанию вкладки получают пустую
	// первую страницу; сценарии с записями переопределяют мок.
	vi.spyOn(api, 'listAutolist').mockResolvedValue(emptyPage);
});

afterEach(() => {
	cleanup();
	autolistStatus.invalidate();
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});

describe('AutolistTab — lifecycle', () => {
	it('offers install when the package is absent and calls the install API', async () => {
		const notInstalled: AutolistStatus = { ...runningStatus, running: false, installed: false, enabled: false };
		const statusSpy = vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(notInstalled);
		const install = vi.spyOn(api, 'installAutolist').mockImplementation(async () => {
			statusSpy.mockResolvedValue(runningStatus);
			return runningStatus;
		});

		render(AutolistTab);
		await screen.findByText(m.autolist_not_installed());
		await fireEvent.click(screen.getByRole('button', { name: m.autolist_install() }));

		expect(install).toHaveBeenCalledOnce();
		await vi.waitFor(() => {
			expect(screen.queryByText(m.autolist_not_installed())).toBeNull();
			expect(screen.getAllByText(m.autolist_capture_active()).length).toBeGreaterThan(0);
		});
	});

	it('offers an update for an outdated package and hides it once updated', async () => {
		const outdated: AutolistStatus = { ...runningStatus, packageVersion: '2.20.1', updateAvailable: true };
		const statusSpy = vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(outdated);
		const install = vi.spyOn(api, 'installAutolist').mockImplementation(async () => {
			statusSpy.mockResolvedValue(runningStatus);
			return runningStatus;
		});

		render(AutolistTab);
		await screen.findByText(m.autolist_update_available({ version: '2.20.1' }));
		await fireEvent.click(screen.getByRole('button', { name: m.autolist_update() }));

		expect(install).toHaveBeenCalledOnce();
		await vi.waitFor(() => expect(screen.queryByRole('button', { name: m.autolist_update() })).toBeNull());
	});

	it('offers enable for an installed-but-disabled satellite', async () => {
		vi.spyOn(api, 'getAutolistStatus')
			.mockResolvedValueOnce({ ...runningStatus, running: false, enabled: false })
			.mockResolvedValue(runningStatus);
		const control = vi.spyOn(api, 'controlAutolist').mockResolvedValue(runningStatus);

		render(AutolistTab);
		await fireEvent.click(await screen.findByRole('button', { name: m.autolist_enable() }));

		expect(control).toHaveBeenCalledWith('enable');
		await vi.waitFor(() => expect(screen.getByText(m.autolist_capture_active())).toBeTruthy());
	});

	it('renders the header disable button with the primary accent variant and no confirmation', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		const control = vi.spyOn(api, 'controlAutolist').mockResolvedValue(runningStatus);

		render(AutolistTab);
		const disable = await screen.findByRole('button', { name: m.autolist_disable() });

		// Акцентная кнопка — variant-primary, никакого подтверждающего модала.
		expect(disable.className).toContain('variant-primary');
		await fireEvent.click(disable);

		expect(control).toHaveBeenCalledWith('disable');
	});
});

describe('AutolistTab — main screen', () => {
	it('shows capture state, target, DNS, WAN verdict and the hourly budget', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		mockCandidateList([candidate()]);

		render(AutolistTab);
		await screen.findByText('example.com');

		expect(screen.getByText(m.autolist_capture_active())).toBeTruthy();
		expect(screen.getByText(m.autolist_dns_final())).toBeTruthy();
		expect(screen.getByText(`3 ${m.autolist_adds_limit({ limit: 50 })}`)).toBeTruthy();
	});

	it('shows the tunnel stat as human-readable label plus kernel name from the interface catalog', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		vi.spyOn(api, 'getAllInterfaces').mockResolvedValue([
			{ name: 'nwg0', label: 'keenetic-home-ocserv', up: true, securityLevel: 'public' },
		]);
		emptyDnsResources();

		render(AutolistTab);
		// value = человекочитаемое имя · kernel-имя; outbound остаётся в sub.
		await screen.findByText('keenetic-home-ocserv · nwg0');
		expect(screen.getByText('→ nwg')).toBeTruthy();
	});

	it('keeps the bare kernel name when the catalog has no label for the interface', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue({ ...runningStatus, targetInterface: 'ppp0' });
		vi.spyOn(api, 'getAllInterfaces').mockResolvedValue([
			{ name: 'ppp0', label: '', up: true, securityLevel: 'public' },
		]);
		emptyDnsResources();

		render(AutolistTab);
		// value = ppp0 (без «·»), sub не показывается.
		await screen.findByText('ppp0');
	});

	it('marks the capture as paused when the WAN monitor holds it', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue({ ...runningStatus, captureActive: false, capturePaused: true, pauseReason: 'wan' });
		mockCandidateList([candidate()]);

		render(AutolistTab);
		await screen.findByText('example.com');

		expect(screen.getByText(m.autolist_capture_paused())).toBeTruthy();
	});

	it('shows sing-box dependency pause in the traffic monitoring stat', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue({ ...runningStatus, captureActive: false, capturePaused: true, pauseReason: 'sing-box' });
		mockCandidateList([candidate()]);

		render(AutolistTab);
		await screen.findByText('example.com');

		expect(screen.getByText(m.autolist_capture_paused_singbox())).toBeTruthy();
		expect(screen.getByText(m.autolist_capture_paused_singbox_hint())).toBeTruthy();
	});
});

describe('AutolistTab — DNS stat description', () => {
	it('describes a named sb: server as transport · address with lowercase transport', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue({ ...runningStatus, resolveVia: 'sb:quad9' });
		emptyInterfaceResources();
		vi.spyOn(api, 'singboxRouterListDNSServers').mockResolvedValue([
			{ tag: 'quad9', type: 'https', server: '9.9.9.9', server_port: 443 },
		]);
		vi.spyOn(api, 'singboxRouterGetDNSGlobals').mockResolvedValue({ final: 'dns-final', strategy: 'prefer_ipv4' });
		vi.spyOn(api, 'singboxRouterListRuleSets').mockResolvedValue([]);

		render(AutolistTab);
		await screen.findByText('quad9');
		expect(screen.getByText('https · 9.9.9.9')).toBeTruthy();
	});

	it('resolves the effective final server for the empty resolveVia', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		emptyInterfaceResources();
		vi.spyOn(api, 'singboxRouterListDNSServers').mockResolvedValue([
			{ tag: 'dns-final', type: 'tls', server: '9.9.9.9', server_port: 853 },
		]);
		vi.spyOn(api, 'singboxRouterGetDNSGlobals').mockResolvedValue({ final: 'dns-final', strategy: 'prefer_ipv4' });
		vi.spyOn(api, 'singboxRouterListRuleSets').mockResolvedValue([]);

		render(AutolistTab);
		// value — «sing-box dns.final», sub — effective final сервер.
		await screen.findByText(m.autolist_dns_final());
		expect(screen.getByText('tls · 9.9.9.9')).toBeTruthy();
	});

	it('omits the description when the final tag has no known server and keeps the tag for an unknown sb: server', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue({ ...runningStatus, resolveVia: 'sb:ghost' });
		emptyInterfaceResources();
		vi.spyOn(api, 'singboxRouterListDNSServers').mockResolvedValue([]);
		vi.spyOn(api, 'singboxRouterGetDNSGlobals').mockResolvedValue({ final: '', strategy: 'prefer_ipv4' });
		vi.spyOn(api, 'singboxRouterListRuleSets').mockResolvedValue([]);

		render(AutolistTab);
		await screen.findByText('ghost');
		// Никаких «undefined» или пустых строк-описаний.
		expect(screen.queryByText(/· 9\.9\.9\.9/)).toBeNull();
	});
});

describe('AutolistTab — candidate actions', () => {
	it('adds a waiting candidate and refreshes the status', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		mockCandidateList([candidate()]);
		const add = vi.spyOn(api, 'addAutolistCandidate').mockResolvedValue();

		render(AutolistTab);
		await screen.findByText('example.com');
		await fireEvent.click(screen.getByRole('button', { name: m.autolist_action_add() }));

		expect(add).toHaveBeenCalledWith('domain|example.com|tcp|443');
	});

	it('shows the forget action with the CircleX icon and the dismiss action with EyeOff', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		mockCandidateList([candidate()]);

		render(AutolistTab);
		await screen.findByText('example.com');

		const forget = screen.getByRole('button', { name: m.autolist_action_forget() });
		expect(forget.querySelector('svg.lucide-circle-x')).toBeTruthy();
		expect(forget.querySelector('svg.lucide-circle-alert')).toBeNull();

		const dismiss = screen.getByRole('button', { name: m.autolist_action_dismiss() });
		expect(dismiss.querySelector('svg.lucide-eye-off')).toBeTruthy();
	});

	it('orders the evidence into three columns: Reason/WAN, Direct/Tunnel, First seen/Last seen', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		mockCandidateList([candidate()]);

		render(AutolistTab);
		await screen.findByText('example.com');

		const evidence = document.querySelector('.autolist-evidence');
		expect(evidence).toBeTruthy();
		const columns = evidence!.querySelectorAll(':scope > div');
		expect(columns).toHaveLength(3);
		const text = (el: Element) => el.textContent ?? '';
		// column 1: Reason then WAN
		expect(text(columns[0])).toContain(m.autolist_col_reason());
		expect(text(columns[0])).toContain(m.autolist_col_wan());
		expect(text(columns[0])).not.toContain(m.autolist_col_direct());
		// column 2: Direct then Tunnel
		expect(text(columns[1])).toContain(m.autolist_col_direct());
		expect(text(columns[1])).toContain(m.autolist_col_tunnel());
		expect(text(columns[1])).not.toContain(m.autolist_col_reason());
		// column 3: First seen then Last seen
		expect(text(columns[2])).toContain(m.autolist_col_first_seen());
		expect(text(columns[2])).toContain(m.autolist_col_last_seen());
	});

	it('keeps the satellite version in the header instead of the meta line', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue({ ...runningStatus, version: '0.9.0' });
		mockCandidateList([candidate()]);

		render(AutolistTab);
		await screen.findByText('example.com');

		// Версия живёт в шапке рядом с «Сателлит работает».
		const runningBadge = screen.getByText(m.autolist_running()).closest('span');
		expect(runningBadge?.textContent).toContain(m.autolist_version());
		expect(runningBadge?.textContent).toContain('0.9.0');
		// В мета-строке под статами версии нет: там только бейдж исчерпания лимита.
		const metaLine = Array.from(document.querySelectorAll('.flex.flex-wrap.items-center.gap-x-6'))
			.filter((el) => !el.closest('.page-header') && !el.matches('.autolist-controls, .autolist-controls *'))
			.map((el) => el.textContent ?? '')
			.join('\n');
		expect(metaLine).not.toContain(m.autolist_version());
		expect(metaLine).not.toContain('0.9.0');
	});

	it('offers explicit remove for an added candidate instead of add', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		const added = candidate({ id: 'domain|added.example|tcp|443', target: { domain: 'added.example', network: 'tcp', port: 443 }, state: 'added' });
		mockCandidateList([], [added]);
		const remove = vi.spyOn(api, 'removeAutolistCandidate').mockResolvedValue();

		render(AutolistTab);
		// Добавленные цели живут на отдельной вкладке Added.
		await fireEvent.click(await screen.findByRole('button', { name: new RegExp(regexEscape(m.autolist_view_added())) }));
		await screen.findByText('added.example');

		expect(screen.queryByRole('button', { name: m.autolist_action_add() })).toBeNull();
		expect(screen.queryByRole('button', { name: m.autolist_action_forget() })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: m.autolist_action_remove() }));
		expect(remove).toHaveBeenCalledWith('domain|added.example|tcp|443');
	});

	it('splits candidates into Candidates, Added and History tabs', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		mockCandidateList(
			[candidate()],
			[candidate({ id: 'domain|added.example|tcp|443', target: { domain: 'added.example', network: 'tcp', port: 443 }, state: 'added' })],
		);

		render(AutolistTab);
		await screen.findByText('example.com');
		// added-карточка не мешает вкладке кандидатов
		expect(screen.queryByText('added.example')).toBeNull();

		await fireEvent.click(screen.getByRole('button', { name: new RegExp(regexEscape(m.autolist_view_added())) }));
		expect(screen.getByText('added.example')).toBeTruthy();
		// на Added нет выбора и массовых кнопок
		expect(screen.queryByRole('button', { name: m.autolist_add_selected() })).toBeNull();
		// история — отдельная вкладка-журнал
		await fireEvent.click(screen.getByRole('button', { name: new RegExp(regexEscape(m.autolist_view_history())) }));
		expect(screen.getByText(m.autolist_history_empty())).toBeTruthy();
	});

	it('keeps technical probe details collapsed until expanded', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		mockCandidateList([candidate()]);

		render(AutolistTab);
		await screen.findByText('example.com');

		const details = screen.getByText(m.autolist_details()).closest('details');
		expect(details?.open).toBe(false);

		await fireEvent.click(screen.getByText(m.autolist_details()));
		expect(details?.open).toBe(true);
		await screen.findByText('curl: (28) Connection timed out');
		expect(details!.textContent).toContain(m.autolist_details_correlation());
		expect(details!.textContent).toContain('c0007');
	});
});

describe('AutolistTab — recheck modal', () => {
	it('renders the check-again button on candidate cards', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		mockCandidateList([candidate()]);

		render(AutolistTab);
		await screen.findByText('example.com');

		const button = screen.getByRole('button', { name: m.autolist_recheck_again() });
		expect(button.querySelector('svg.lucide-refresh-cw')).toBeTruthy();
	});

	it('opens the modal on click, runs the recheck and shows the refreshed evidence', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		mockCandidateList([candidate()]);
		const recheck = vi.spyOn(api, 'recheckAutolistCandidate').mockResolvedValue(
			candidate({ direct: { verdict: 'blocked', durationMs: 12_345, detail: 'timed out again' } }),
		);

		render(AutolistTab);
		await screen.findByText('example.com');
		await fireEvent.click(screen.getByRole('button', { name: m.autolist_recheck_again() }));

		// Клик по кнопке запускает прогон по id открытой карточки.
		await vi.waitFor(() => expect(recheck).toHaveBeenCalledWith('domain|example.com|tcp|443'));
		// Свежая длительность direct-проба из ответа сателлита.
		await vi.waitFor(() => expect(screen.getByText(m.autolist_duration_s({ value: '12.3' }))).toBeTruthy());
		expect(screen.getByText(recheckTitle('example.com'))).toBeTruthy();
	});

	it('does not open the recheck modal while the card action is busy', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		mockCandidateList([candidate()]);
		let releaseAdd!: () => void;
		const gate = new Promise<void>((resolve) => (releaseAdd = resolve));
		vi.spyOn(api, 'addAutolistCandidate').mockReturnValue(gate);
		const recheck = vi.spyOn(api, 'recheckAutolistCandidate').mockResolvedValue(candidate());

		render(AutolistTab);
		await screen.findByText('example.com');
		await fireEvent.click(screen.getByRole('button', { name: m.autolist_action_add() }));

		// Карточка busy: recheck не открывается.
		await fireEvent.click(screen.getByRole('button', { name: m.autolist_recheck_again() }));
		expect(recheck).not.toHaveBeenCalled();

		releaseAdd();
		await vi.waitFor(() => expect(recheck).not.toHaveBeenCalled());
	});

	it('closes the modal after a successful recheck-modal action and refreshes the status', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		mockCandidateList([candidate()]);
		const recheck = vi.spyOn(api, 'recheckAutolistCandidate').mockResolvedValue(candidate());
		const add = vi.spyOn(api, 'addAutolistCandidate').mockResolvedValue();

		render(AutolistTab);
		await screen.findByText('example.com');
		await fireEvent.click(screen.getByRole('button', { name: m.autolist_recheck_again() }));
		await vi.waitFor(() => expect(recheck).toHaveBeenCalledTimes(1));

		// Кнопка «В туннель» из футера модалки.
		const modal = screen.getByText(recheckTitle('example.com')).closest('.modal-backdrop') as HTMLElement;
		expect(modal).toBeTruthy();
		const addInModal = within(modal).getByRole('button', { name: m.autolist_action_add() });
		expect(addInModal).toBeTruthy();

		await fireEvent.click(addInModal);
		await vi.waitFor(() => expect(add).toHaveBeenCalledWith('domain|example.com|tcp|443'));
		// Успех закрывает модалку и обновляет стор.
		await vi.waitFor(() => expect(screen.queryByText(recheckTitle('example.com'))).toBeNull());
	});

	it('keeps the modal open after a failed recheck-modal action', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		mockCandidateList([candidate()]);
		vi.spyOn(api, 'recheckAutolistCandidate').mockResolvedValue(candidate());
		vi.spyOn(api, 'addAutolistCandidate').mockRejectedValue(new Error('ruleset is locked'));

		render(AutolistTab);
		await screen.findByText('example.com');
		await fireEvent.click(screen.getByRole('button', { name: m.autolist_recheck_again() }));
		await vi.waitFor(() => expect(screen.getByText(recheckTitle('example.com'))).toBeTruthy());

		const modal = screen.getByText(recheckTitle('example.com')).closest('.modal-backdrop') as HTMLElement;
		await fireEvent.click(within(modal).getByRole('button', { name: m.autolist_action_add() }));

		await vi.waitFor(() => expect(notifications.error).toHaveBeenCalledWith('ruleset is locked'));
		expect(screen.getByText(recheckTitle('example.com'))).toBeTruthy();
	});

	it('dismisses a candidate from the modal footer and closes', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		mockCandidateList([candidate()]);
		vi.spyOn(api, 'recheckAutolistCandidate').mockResolvedValue(candidate());
		const dismiss = vi.spyOn(api, 'dismissAutolistCandidate').mockResolvedValue();

		render(AutolistTab);
		await screen.findByText('example.com');
		await fireEvent.click(screen.getByRole('button', { name: m.autolist_recheck_again() }));
		await vi.waitFor(() => expect(screen.getByText(recheckTitle('example.com'))).toBeTruthy());

		const modal = screen.getByText(recheckTitle('example.com')).closest('.modal-backdrop') as HTMLElement;
		await fireEvent.click(within(modal).getByRole('button', { name: m.autolist_action_dismiss() }));

		await vi.waitFor(() => expect(dismiss).toHaveBeenCalledWith('domain|example.com|tcp|443'));
		await vi.waitFor(() => expect(screen.queryByText(recheckTitle('example.com'))).toBeNull());
	});

	it('shows remove instead of add for an added candidate in the modal footer', async () => {
		const added = candidate({ id: 'domain|added.example|tcp|443', target: { domain: 'added.example', network: 'tcp', port: 443 }, state: 'added' });
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		mockCandidateList([], [added]);
		const recheck = vi.spyOn(api, 'recheckAutolistCandidate').mockResolvedValue(added);
		const remove = vi.spyOn(api, 'removeAutolistCandidate').mockResolvedValue();

		render(AutolistTab);
		await fireEvent.click(await screen.findByRole('button', { name: new RegExp(regexEscape(m.autolist_view_added())) }));
		await screen.findByText('added.example');
		await fireEvent.click(screen.getByRole('button', { name: m.autolist_recheck_again() }));
		await vi.waitFor(() => expect(recheck).toHaveBeenCalledWith('domain|added.example|tcp|443'));

		const modal = screen.getByText(recheckTitle('added.example')).closest('.modal-backdrop') as HTMLElement;
		expect(within(modal).queryByRole('button', { name: m.autolist_action_add() })).toBeNull();
		expect(within(modal).getByRole('button', { name: m.autolist_action_remove() })).toBeTruthy();
		await fireEvent.click(within(modal).getByRole('button', { name: m.autolist_action_remove() }));
		await vi.waitFor(() => expect(remove).toHaveBeenCalledWith('domain|added.example|tcp|443'));
	});
});

describe('AutolistTab — bulk actions', () => {
	const ipCandidate = (): AutolistCandidate =>
		candidate({
			id: 'ip|198.51.100.7',
			target: { ip: '198.51.100.7', network: 'udp', port: 443 },
		});

	async function selectTwo(rendered: Awaited<ReturnType<typeof render<typeof AutolistTab>>>) {
		const boxes = rendered.container.querySelectorAll<HTMLInputElement>('.card input[type="checkbox"]');
		await fireEvent.click(boxes[0]);
		await fireEvent.click(boxes[1]);
	}

	it('selects all candidates, shows the selected count and batch-adds by candidate ID', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		mockCandidateList([candidate(), candidate({ id: 'domain|second.example|tcp|443', target: { domain: 'second.example', network: 'tcp', port: 443 } })]);
		const batchAdd = vi.spyOn(api, 'addAutolistCandidates').mockResolvedValue({ ok: [], failed: [] });

		const rendered = render(AutolistTab);
		await screen.findByText('example.com');

		expect(screen.queryByText(m.autolist_selected({ count: 0 }))).toBeTruthy();
		await fireEvent.click(screen.getByRole('checkbox', { name: m.autolist_select_all() }));

		expect(screen.getByText(m.autolist_selected({ count: 2 }))).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: m.autolist_add_selected() }));

		await vi.waitFor(() =>
			expect(batchAdd).toHaveBeenCalledWith(['domain|example.com|tcp|443', 'domain|second.example|tcp|443']),
		);
		void selectTwo; // helper used by other tests
	});

	it('hides selected candidates in one batch call with per-candidate IDs', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		mockCandidateList([candidate(), ipCandidate()]);
		const batchHide = vi.spyOn(api, 'dismissAutolistCandidates').mockResolvedValue({ ok: [], failed: [] });

		const rendered = render(AutolistTab);
		await screen.findByText('example.com');
		await selectTwo(rendered);
		await fireEvent.click(screen.getByRole('button', { name: m.autolist_hide_selected() }));

		await vi.waitFor(() =>
			expect(batchHide).toHaveBeenCalledWith(['domain|example.com|tcp|443', 'ip|198.51.100.7']),
		);
	});

	it('surfaces per-ID batch failures as an error list, not a success toast', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		mockCandidateList([candidate(), ipCandidate()]);
		vi.spyOn(api, 'addAutolistCandidates').mockResolvedValue({
			ok: ['domain|example.com|tcp|443'],
			failed: [{ id: 'ip|198.51.100.7', error: 'apply failed after content update' }],
		});

		const rendered = render(AutolistTab);
		await screen.findByText('example.com');
		await selectTwo(rendered);
		await fireEvent.click(screen.getByRole('button', { name: m.autolist_add_selected() }));

		await vi.waitFor(() => expect(screen.getByText('ip|198.51.100.7')).toBeTruthy());
		expect(screen.getByText(/apply failed after content update/)).toBeTruthy();
	});

	it('blocks Disable forever with a clear error when an IP-only candidate is selected', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		mockCandidateList([candidate(), ipCandidate()]);
		const getConfig = vi.spyOn(api, 'getAutolistConfig');
		const setConfig = vi.spyOn(api, 'setAutolistConfig').mockResolvedValue();

		const rendered = render(AutolistTab);
		await screen.findByText('example.com');
		await selectTwo(rendered);
		await fireEvent.click(screen.getByRole('button', { name: m.autolist_disable_forever() }));

		// Конфиг не читаем и не пишем: ошибка валидации до любого запроса.
		expect(getConfig).not.toHaveBeenCalled();
		expect(setConfig).not.toHaveBeenCalled();
		await vi.waitFor(() =>
			expect(notifications.error).toHaveBeenCalledWith(m.autolist_bulk_exclude_ip()),
		);
	});

	it('Disable forever merges domains into the live config, then batch-forgets the cards', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		mockCandidateList([candidate(), candidate({ id: 'domain|second.example|tcp|443', target: { domain: 'second.example', network: 'tcp', port: 443 } })]);
		vi.spyOn(api, 'getAutolistConfig').mockResolvedValue({ ...fullConfig, excludeDomains: ['keep.example'] });
		const setConfig = vi.spyOn(api, 'setAutolistConfig').mockResolvedValue();
		vi.spyOn(api, 'forgetAutolistCandidates')
			.mockResolvedValue({ ok: ['domain|example.com|tcp|443'], failed: [{ id: 'domain|second.example|tcp|443', error: 'not found' }] });

		const rendered = render(AutolistTab);
		await screen.findByText('example.com');
		await selectTwo(rendered);
		await fireEvent.click(screen.getByRole('button', { name: m.autolist_disable_forever() }));

		await vi.waitFor(() => expect(setConfig).toHaveBeenCalledTimes(1));
		const sent = setConfig.mock.calls[0][0] as unknown as { excludeDomains: string[] };
		expect([...sent.excludeDomains].sort()).toEqual(['example.com', 'keep.example', 'second.example']);

		// Конфиг сохранён, forget частично упал — сообщаем об этом, не молчим.
		await vi.waitFor(() =>
			expect(notifications.warning).toHaveBeenCalledWith(m.autolist_bulk_exclude_forget_err()),
		);
	});
});

describe('AutolistTab — history', () => {
	it('renders add and remove records with source and result', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		mockHistoryList([
			{
				at: new Date().toISOString(),
				domain: 'example.com',
				network: 'tcp',
				port: 443,
				action: 'added',
				source: 'auto',
				interface: 'nwg0',
				outbound: 'nwg',
				reason: 'tcp-rst',
				result: 'ok',
			},
			{
				at: new Date().toISOString(),
				domain: 'old.example.org',
				action: 'removed',
				source: 'user',
				result: 'error: readback failed',
			},
		]);

		render(AutolistTab);
		await screen.findByRole('button', { name: new RegExp(regexEscape(m.autolist_view_history())) });
		await fireEvent.click(screen.getByRole('button', { name: new RegExp(regexEscape(m.autolist_view_history())) }));

		expect(screen.getByText(m.autolist_history_added())).toBeTruthy();
		expect(screen.getByText(m.autolist_history_removed())).toBeTruthy();
		expect(screen.getByText(m.autolist_source_auto())).toBeTruthy();
		expect(screen.getAllByText(/readback failed/).length).toBeGreaterThan(0);
	});

	it('restores a dismissed entry by its exact candidate ID, not by removed history', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		mockHistoryList([
			{
				at: new Date().toISOString(), domain: 'example.com', network: 'tcp', port: 443,
				action: 'dismissed', source: 'user', result: 'ok',
			},
			{
				at: new Date().toISOString(), domain: 'removed.example', action: 'removed', source: 'user', result: 'ok',
			},
		]);
		const restore = vi.spyOn(api, 'restoreAutolistCandidate').mockResolvedValue();
		render(AutolistTab);
		await screen.findByRole('button', { name: new RegExp(regexEscape(m.autolist_view_history())) });
		await fireEvent.click(screen.getByRole('button', { name: new RegExp(regexEscape(m.autolist_view_history())) }));
		// Строка журнала: «example.com TCP/443».
		await screen.findByText('example.com TCP/443');
		const buttons = screen.getAllByRole('button', { name: m.autolist_action_restore() });
		expect(buttons).toHaveLength(1);
		await fireEvent.click(buttons[0]);
		await vi.waitFor(() => expect(restore).toHaveBeenCalledWith('domain|example.com|tcp|443'));
	});
});

describe('AutolistTab — settings', () => {
	it.each([
		{ name: 'omits config data', body: { success: true } },
		{ name: 'returns null config data', body: { success: true, data: null } },
	])('blocks saving and automatic-add confirmation when the config response $name', async ({ body }) => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		const getConfig = vi.spyOn(api, 'getAutolistConfig');
		vi.stubGlobal('fetch', vi.fn().mockResolvedValue(new Response(JSON.stringify(body), {
			status: 200,
			headers: { 'Content-Type': 'application/json' },
		})));
		emptyResources();
		const save = vi.spyOn(api, 'setAutolistConfig').mockResolvedValue();

		render(AutolistTab);
		await fireEvent.click(await screen.findByRole('button', { name: m.autolist_settings() }));
		await vi.waitFor(() => expect(getConfig).toHaveBeenCalledTimes(1));
		await expect(getConfig.mock.results[0].value).rejects.toThrow();

		const autoToggle = await screen.findByRole('checkbox', { name: m.autolist_cfg_auto() });
		const saveButton = screen.getByRole('button', { name: m.common_save() });
		expect(autoToggle.hasAttribute('disabled')).toBe(true);
		expect(saveButton.hasAttribute('disabled')).toBe(true);
		await fireEvent.click(autoToggle);
		await fireEvent.click(saveButton);
		expect(screen.queryByRole('button', { name: m.autolist_auto_confirm_yes() })).toBeNull();
		expect(save).not.toHaveBeenCalled();
	});

	it('disables the automatic-add toggle entirely while the tunnel probe is off', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		vi.spyOn(api, 'getAutolistConfig').mockResolvedValue({ ...fullConfig, tunnelProbe: false });
		emptyResources();
		const save = vi.spyOn(api, 'setAutolistConfig').mockResolvedValue();

		render(AutolistTab);
		await fireEvent.click(await screen.findByRole('button', { name: m.autolist_settings() }));
		const autoToggle = await screen.findByRole('checkbox', { name: m.autolist_cfg_auto() });

		expect(autoToggle.hasAttribute('disabled')).toBe(true);
		await fireEvent.click(autoToggle);
		expect(screen.queryByRole('button', { name: m.autolist_auto_confirm_yes() })).toBeNull();

		await fireEvent.click(screen.getByRole('button', { name: m.common_save() }));
		await vi.waitFor(() => expect(save).toHaveBeenCalledTimes(1));
		expect((save.mock.calls[0][0]).autoAdd).toBe(false);
		expect((save.mock.calls[0][0]).tunnelProbe).toBe(false);
	});

	it('turning the tunnel probe off clears autoAdd in the draft; re-enabling does not restore it', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		vi.spyOn(api, 'getAutolistConfig').mockResolvedValue({ ...fullConfig, autoAdd: true });
		emptyResources();
		const save = vi.spyOn(api, 'setAutolistConfig').mockResolvedValue();

		render(AutolistTab);
		await fireEvent.click(await screen.findByRole('button', { name: m.autolist_settings() }));
		const tunnelToggle = await screen.findByRole('checkbox', { name: m.autolist_cfg_tunnel_probe() });
		const autoToggle = await screen.findByRole('checkbox', { name: m.autolist_cfg_auto() });

		// autoAdd=true прочитан, tunnel выключаем — autoAdd гаснет.
		await fireEvent.click(tunnelToggle);
		expect(autoToggle.hasAttribute('disabled')).toBe(true);

		// Включаем tunnel обратно — autoAdd сам не возвращается.
		await fireEvent.click(tunnelToggle);
		expect(autoToggle.hasAttribute('disabled')).toBe(false);
		expect((autoToggle as HTMLInputElement).checked).toBe(false);

		await fireEvent.click(screen.getByRole('button', { name: m.common_save() }));
		await vi.waitFor(() => expect(save).toHaveBeenCalledTimes(1));
		expect((save.mock.calls[0][0]).autoAdd).toBe(false);
		expect((save.mock.calls[0][0]).tunnelProbe).toBe(true);
	});

	it('saves the eleven supported settings and closes the modal on success', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		vi.spyOn(api, 'getAutolistConfig').mockResolvedValue(fullConfig);
		emptyResources();
		const save = vi.spyOn(api, 'setAutolistConfig').mockResolvedValue();

		render(AutolistTab);
		await fireEvent.click(await screen.findByRole('button', { name: m.autolist_settings() }));
		const wanInput = await screen.findByLabelText(m.autolist_cfg_wan_url());
		await fireEvent.input(wanInput, { target: { value: 'https://example.com/health' } });
		const debugToggle = screen.getByRole('checkbox', { name: m.autolist_cfg_journal_debug() });
		expect((debugToggle as HTMLInputElement).checked).toBe(false);
		await fireEvent.click(debugToggle);
		await fireEvent.click(screen.getByRole('button', { name: m.common_save() }));

		await vi.waitFor(() => expect(save).toHaveBeenCalledTimes(1));
		const sent = save.mock.calls[0][0] as unknown as Record<string, unknown>;
		expect(Object.keys(sent).sort()).toEqual([
			'addsPerHour',
			'autoAdd',
			'excludeDomains',
			'excludeRuleSets',
			'journalDebug',
			'resolveVia',
			'targetInterface',
			'tunnelProbe',
			'udpEnabled',
			'wanCheckUrl',
			'wanMonitorEnabled',
		]);
		expect(sent.wanCheckUrl).toBe('https://example.com/health');
		expect(sent.addsPerHour).toBe(50);
		expect(sent.journalDebug).toBe(true);
		await vi.waitFor(() => expect(screen.queryByRole('button', { name: m.common_save() })).toBeNull());
	});

	it('sends the edited additions-per-hour value as a number in the config payload', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		vi.spyOn(api, 'getAutolistConfig').mockResolvedValue(fullConfig);
		emptyResources();
		const save = vi.spyOn(api, 'setAutolistConfig').mockResolvedValue();

		render(AutolistTab);
		await fireEvent.click(await screen.findByRole('button', { name: m.autolist_settings() }));
		const addsInput = await screen.findByLabelText(m.autolist_cfg_adds_per_hour());
		// Input отдаёт строку даже с type="number".
		await fireEvent.input(addsInput, { target: { value: '120' } });
		await fireEvent.click(screen.getByRole('button', { name: m.common_save() }));

		await vi.waitFor(() => expect(save).toHaveBeenCalledTimes(1));
		expect((save.mock.calls[0][0]).addsPerHour).toBe(120);
	});

	it('falls back to the previous draft when the additions-per-hour input is cleared or non-numeric', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		vi.spyOn(api, 'getAutolistConfig').mockResolvedValue(fullConfig);
		emptyResources();
		const save = vi.spyOn(api, 'setAutolistConfig').mockResolvedValue();

		render(AutolistTab);
		await fireEvent.click(await screen.findByRole('button', { name: m.autolist_settings() }));
		const addsInput = await screen.findByLabelText(m.autolist_cfg_adds_per_hour());
		await fireEvent.input(addsInput, { target: { value: '' } });
		await fireEvent.click(screen.getByRole('button', { name: m.common_save() }));

		await vi.waitFor(() => expect(save).toHaveBeenCalledTimes(1));
		// Пустой ввод не переписывает черновик: уходит прочитанное 50.
		expect((save.mock.calls[0][0]).addsPerHour).toBe(50);
	});

	it('applies the default 50 additions/hour when the saved config omits the field', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		vi.spyOn(api, 'getAutolistConfig').mockResolvedValue({ ...fullConfig, addsPerHour: undefined });
		emptyResources();
		const save = vi.spyOn(api, 'setAutolistConfig').mockResolvedValue();

		render(AutolistTab);
		await fireEvent.click(await screen.findByRole('button', { name: m.autolist_settings() }));
		const addsInput = await screen.findByLabelText(m.autolist_cfg_adds_per_hour());
		expect((addsInput as HTMLInputElement).value).toBe('50');

		await fireEvent.click(screen.getByRole('button', { name: m.common_save() }));
		await vi.waitFor(() => expect(save).toHaveBeenCalledTimes(1));
		expect((save.mock.calls[0][0]).addsPerHour).toBe(50);
	});
});

describe('AutolistTab — teardown objects', () => {
	const stoppedStatus: AutolistStatus = { ...runningStatus, running: false, captureActive: false };

	it('offers the danger teardown button in the stopped card and removes objects after confirmation', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(stoppedStatus);
		emptyResources();
		const teardown = vi.spyOn(api, 'teardownAutolistObjects').mockResolvedValue({ backupSaved: true });

		render(AutolistTab);
		const button = await screen.findByRole('button', { name: m.autolist_teardown_button() });
		expect(button.className).toContain('variant-outline-danger');

		await fireEvent.click(button);
		expect(teardown).not.toHaveBeenCalled();

		const confirmTitle = await screen.findByText(m.autolist_teardown_title());
		const confirmModal = confirmTitle.closest('.modal-backdrop') as HTMLElement;
		expect(confirmModal).toBeTruthy();
		const confirmButton = within(confirmModal).getByRole('button', { name: m.autolist_teardown_confirm() });
		expect(confirmButton.className).toContain('variant-danger');

		await fireEvent.click(confirmButton);
		await vi.waitFor(() => expect(teardown).toHaveBeenCalledTimes(1));
		expect(notifications.success).toHaveBeenCalledWith(m.autolist_teardown_success());
		await vi.waitFor(() => expect(screen.queryByText(m.autolist_teardown_title())).toBeNull());
	});

	it('cancel does nothing', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(stoppedStatus);
		emptyResources();
		const teardown = vi.spyOn(api, 'teardownAutolistObjects').mockResolvedValue({ backupSaved: true });

		render(AutolistTab);
		await fireEvent.click(await screen.findByRole('button', { name: m.autolist_teardown_button() }));
		const confirmTitle = await screen.findByText(m.autolist_teardown_title());
		const confirmModal = confirmTitle.closest('.modal-backdrop') as HTMLElement;
		await fireEvent.click(within(confirmModal).getByRole('button', { name: m.common_cancel() }));

		expect(screen.queryByText(m.autolist_teardown_title())).toBeNull();
		expect(teardown).not.toHaveBeenCalled();
	});

	it('reports a failed teardown through the error notification', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(stoppedStatus);
		emptyResources();
		vi.spyOn(api, 'teardownAutolistObjects').mockRejectedValue(
			Object.assign(new Error('outbound referenced'), { status: 409 }),
		);

		render(AutolistTab);
		await fireEvent.click(await screen.findByRole('button', { name: m.autolist_teardown_button() }));
		const confirmTitle = await screen.findByText(m.autolist_teardown_title());
		const confirmModal = confirmTitle.closest('.modal-backdrop') as HTMLElement;
		await fireEvent.click(within(confirmModal).getByRole('button', { name: m.autolist_teardown_confirm() }));

		await vi.waitFor(() => expect(notifications.error).toHaveBeenCalledWith(m.autolist_teardown_err_running()));
		expect(notifications.success).not.toHaveBeenCalled();
	});

	it('warns when the teardown happened but the snapshot could not be saved', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(stoppedStatus);
		emptyResources();
		vi.spyOn(api, 'teardownAutolistObjects').mockResolvedValue({ backupSaved: false });

		render(AutolistTab);
		await fireEvent.click(await screen.findByRole('button', { name: m.autolist_teardown_button() }));
		const confirmTitle = await screen.findByText(m.autolist_teardown_title());
		const confirmModal = confirmTitle.closest('.modal-backdrop') as HTMLElement;
		await fireEvent.click(within(confirmModal).getByRole('button', { name: m.autolist_teardown_confirm() }));

		await vi.waitFor(() => expect(notifications.warning).toHaveBeenCalledWith(m.autolist_backup_toast_nosnapshot()));
		expect(notifications.success).not.toHaveBeenCalled();
	});
});

describe('AutolistTab — removed-objects snapshot', () => {
	const stoppedStatus: AutolistStatus = { ...runningStatus, running: false, captureActive: false };
	const stoppedWithBackup: AutolistStatus = { ...stoppedStatus, hasRemovedBackup: true };

	it('hides the restore button without a snapshot', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(stoppedStatus);
		emptyResources();

		render(AutolistTab);
		await screen.findByRole('button', { name: m.autolist_teardown_button() });
		expect(screen.queryByRole('button', { name: m.autolist_backup_button() })).toBeNull();
	});

	it('offers restore/discard in the dialog when a snapshot exists and restores through the API', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(stoppedWithBackup);
		emptyResources();
		vi.spyOn(api, 'getAutolistBackup').mockResolvedValue({ exists: true, capturedAt: new Date('2026-11-16T10:00:00Z').toISOString() });
		const restore = vi.spyOn(api, 'restoreAutolistObjects').mockResolvedValue();
		const discard = vi.spyOn(api, 'discardAutolistBackup').mockResolvedValue();

		render(AutolistTab);
		const button = await screen.findByRole('button', { name: m.autolist_backup_button() });
		await fireEvent.click(button);
		expect(restore).not.toHaveBeenCalled();
		expect(discard).not.toHaveBeenCalled();

		const title = await screen.findByText(m.autolist_backup_title());
		const modal = title.closest('.modal-backdrop') as HTMLElement;
		expect(within(modal).getByRole('button', { name: m.autolist_backup_restore() })).toBeTruthy();
		expect(within(modal).getByRole('button', { name: m.autolist_backup_discard() })).toBeTruthy();

		await fireEvent.click(within(modal).getByRole('button', { name: m.autolist_backup_restore() }));
		await vi.waitFor(() => expect(restore).toHaveBeenCalledTimes(1));
		expect(discard).not.toHaveBeenCalled();
		expect(notifications.success).toHaveBeenCalledWith(m.autolist_backup_success());
		await vi.waitFor(() => expect(screen.queryByText(m.autolist_backup_title())).toBeNull());
	});

	it('discards the snapshot through the API on «start fresh»', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(stoppedWithBackup);
		emptyResources();
		vi.spyOn(api, 'getAutolistBackup').mockResolvedValue({ exists: true });
		const restore = vi.spyOn(api, 'restoreAutolistObjects').mockResolvedValue();
		const discard = vi.spyOn(api, 'discardAutolistBackup').mockResolvedValue();

		render(AutolistTab);
		await fireEvent.click(await screen.findByRole('button', { name: m.autolist_backup_button() }));
		const title = await screen.findByText(m.autolist_backup_title());
		const modal = title.closest('.modal-backdrop') as HTMLElement;
		await fireEvent.click(within(modal).getByRole('button', { name: m.autolist_backup_discard() }));

		await vi.waitFor(() => expect(discard).toHaveBeenCalledTimes(1));
		expect(restore).not.toHaveBeenCalled();
		expect(notifications.success).toHaveBeenCalledWith(m.autolist_backup_discarded());
	});

	it('translates the 409 «objects already exist» refusal of restore', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(stoppedWithBackup);
		emptyResources();
		vi.spyOn(api, 'getAutolistBackup').mockResolvedValue({ exists: true });
		vi.spyOn(api, 'restoreAutolistObjects').mockRejectedValue(Object.assign(new Error('already exist'), { status: 409 }));

		render(AutolistTab);
		await fireEvent.click(await screen.findByRole('button', { name: m.autolist_backup_button() }));
		const title = await screen.findByText(m.autolist_backup_title());
		const modal = title.closest('.modal-backdrop') as HTMLElement;
		await fireEvent.click(within(modal).getByRole('button', { name: m.autolist_backup_restore() }));

		await vi.waitFor(() => expect(notifications.error).toHaveBeenCalledWith(m.autolist_backup_err_exists()));
	});
});

describe('AutolistTab — clear history', () => {	it('shows a danger block in settings and clears history after a red confirmation', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		vi.spyOn(api, 'getAutolistConfig').mockResolvedValue(fullConfig);
		emptyResources();
		const clear = vi.spyOn(api, 'clearAutolistHistory').mockResolvedValue();

		render(AutolistTab);
		await fireEvent.click(await screen.findByRole('button', { name: m.autolist_settings() }));

		// Опасный блок с иконкой корзины и кнопкой очистки.
		const block = await screen.findByText(m.autolist_history_clear_hint());
		expect(block.closest('.autolist-warning')?.className).toContain('bg-error');
		expect(block.closest('.autolist-warning')!.querySelector('svg.lucide-trash-2')).toBeTruthy();

		await fireEvent.click(screen.getByRole('button', { name: m.autolist_history_clear() }));
		expect(clear).not.toHaveBeenCalled();

		// Красный подтверждающий модал: danger-кнопка подтверждения.
		const confirmTitle = await screen.findByText(m.autolist_history_clear_confirm_title());
		const confirmModal = confirmTitle.closest('.modal-backdrop') as HTMLElement;
		expect(confirmModal).toBeTruthy();
		const confirmButton = within(confirmModal).getByRole('button', { name: m.autolist_history_clear_confirm_yes() });
		expect(confirmButton.className).toContain('variant-danger');

		await fireEvent.click(confirmButton);
		await vi.waitFor(() => expect(clear).toHaveBeenCalledTimes(1));
		expect(notifications.success).toHaveBeenCalledWith(m.autolist_history_clear_ok());
		// После очистки подтягиваем статус: журнал в StatStrip/вкладке пустеет.
		await vi.waitFor(() => expect(screen.queryByText(m.autolist_history_clear_confirm_title())).toBeNull());
	});

	it('cancel does nothing: no API call, history stays, confirmation just closes', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		vi.spyOn(api, 'getAutolistConfig').mockResolvedValue(fullConfig);
		emptyResources();
		const clear = vi.spyOn(api, 'clearAutolistHistory').mockResolvedValue();

		render(AutolistTab);
		await fireEvent.click(await screen.findByRole('button', { name: m.autolist_settings() }));
		await fireEvent.click(await screen.findByRole('button', { name: m.autolist_history_clear() }));
		const confirmTitle = await screen.findByText(m.autolist_history_clear_confirm_title());
		const confirmModal = confirmTitle.closest('.modal-backdrop') as HTMLElement;

		await fireEvent.click(within(confirmModal).getByRole('button', { name: m.common_cancel() }));

		expect(screen.queryByText(m.autolist_history_clear_confirm_title())).toBeNull();
		expect(clear).not.toHaveBeenCalled();
		expect(notifications.error).not.toHaveBeenCalled();
	});

	it('reports a failed clear through the error notification and keeps the modal flow usable', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		vi.spyOn(api, 'getAutolistConfig').mockResolvedValue(fullConfig);
		emptyResources();
		vi.spyOn(api, 'clearAutolistHistory').mockRejectedValue(new Error('satellite is not answering'));

		render(AutolistTab);
		await fireEvent.click(await screen.findByRole('button', { name: m.autolist_settings() }));
		await fireEvent.click(await screen.findByRole('button', { name: m.autolist_history_clear() }));
		const confirmTitle = await screen.findByText(m.autolist_history_clear_confirm_title());
		const confirmModal = confirmTitle.closest('.modal-backdrop') as HTMLElement;

		await fireEvent.click(within(confirmModal).getByRole('button', { name: m.autolist_history_clear_confirm_yes() }));

		await vi.waitFor(() => expect(notifications.error).toHaveBeenCalledWith('satellite is not answering'));
	});
});

describe('AutolistTab — new settings strings follow the locale (ru/en)', () => {
	afterEach(() => {
		locale.set('ru');
	});

	it('history-clear block, confirmation and additions-per-hour render in ru and switch to en', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		vi.spyOn(api, 'getAutolistConfig').mockResolvedValue(fullConfig);
		emptyResources();

		render(AutolistTab);
		await fireEvent.click(await screen.findByRole('button', { name: 'Настройки' }));

		// Русские строки опасного блока и поля бюджета. Заголовок совпадает
		// с подписью кнопки — проверяем по вхождениям.
		expect(screen.getAllByText('Очистить историю').length).toBe(2);
		expect(screen.getByText('Удаляет только записи журнала. Кандидаты, правила и бюджет добавлений не затрагиваются.')).toBeTruthy();
		const addsInput = screen.getByLabelText('Добавлений в час');
		expect((addsInput as HTMLInputElement).value).toBe('50');

		// Подтверждение: русские заголовок и текст. После открытия модал
		// добавляет третью одноимённую кнопку-подтверждение.
		await fireEvent.click(screen.getByRole('button', { name: 'Очистить историю' }));
		expect(screen.getAllByText('Очистить историю').length).toBe(3);
		expect(screen.getByText('Очистить историю?')).toBeTruthy();
		expect(screen.getByText('Все записи журнала будут удалены безвозвратно. Кандидаты, правила и бюджет добавлений не затрагиваются.')).toBeTruthy();

		locale.set('en');
		flushSync();

		// Английские строки той же модалки настроек.
		expect(screen.getAllByText('Clear history').length).toBe(3);
		expect(screen.getByText('Removes journal records only. Candidates, rules and the additions budget are not touched.')).toBeTruthy();
		expect(screen.getByLabelText('Additions per hour')).toBeTruthy();
		// Подтверждение перерисовалось на английский без перемонтирования.
		expect(screen.getByText('Clear history?')).toBeTruthy();
		expect(screen.getByText('All journal records will be deleted permanently. Candidates, rules and the additions budget are not touched.')).toBeTruthy();
		// Обе кнопки (блок + подтверждение) перевелись.
		expect(screen.getAllByRole('button', { name: 'Clear history' }).length).toBe(2);
	});
});

describe('AutolistTab — tunnel interface options from the tunnel catalog', () => {
	/**
	 * Открыть настройки и развернуть дропдаун «Интерфейс туннеля».
	 * Данные каталога передаются параметром: allSettled читается однократно
	 * за рендер (probeResourcesFetched), моки должны стоять ДО него.
	 */
	async function openTargetListbox(catalog: {
		ifaces?: RouterInterface[];
		awgTags?: AWGTagInfo[];
		singboxTunnels?: SingboxTunnel[];
		subscriptions?: Array<{ label: string; proxyIndex: number; enabled: boolean }>;
		targetInterface?: string;
	} = {}): Promise<HTMLElement> {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		vi.spyOn(api, 'getAutolistConfig').mockResolvedValue(
			catalog.targetInterface === undefined ? fullConfig : { ...fullConfig, targetInterface: catalog.targetInterface },
		);
		vi.spyOn(api, 'getAWGTags').mockResolvedValue(catalog.awgTags ?? []);
		if (!vi.isMockFunction(api.getAWGOutboundInterfaces)) vi.spyOn(api, 'getAWGOutboundInterfaces').mockResolvedValue([]);
		vi.spyOn(api, 'singboxListTunnels').mockResolvedValue(catalog.singboxTunnels ?? []);
		vi.spyOn(api, 'listSubscriptions').mockResolvedValue((catalog.subscriptions ?? []) as never);
		vi.spyOn(api, 'getAllInterfaces').mockResolvedValue(catalog.ifaces ?? []);
		vi.spyOn(api, 'singboxRouterListDNSServers').mockResolvedValue([]);
		vi.spyOn(api, 'singboxRouterGetDNSGlobals').mockResolvedValue({ final: 'dns-final', strategy: 'prefer_ipv4' });
		vi.spyOn(api, 'singboxRouterListRuleSets').mockResolvedValue([]);

		render(AutolistTab);
		await fireEvent.click(await screen.findByRole('button', { name: m.autolist_settings() }));
		await screen.findByLabelText(m.autolist_cfg_wan_url());
		// Первый trigger-listbox на странице настроек — дропдаун цели.
		const trigger = document.querySelector('button[aria-haspopup="listbox"]') as HTMLElement;
		await fireEvent.click(trigger);
		const panel = document.querySelector('.dropdown-panel');
		expect(panel).toBeTruthy();
		return panel as HTMLElement;
	}

	function optionLabels(panel: HTMLElement): string[] {
		return Array.from(panel.querySelectorAll('.option-label')).map((el) => el.textContent ?? '');
	}

	it('requires explicit binding of an active AWG interface before saving it', async () => {
		vi.spyOn(api, 'getAWGOutboundInterfaces').mockResolvedValue([
			{ name: 'opkgtun10', label: 'WARP HEL', kind: 'managed', up: true },
		]);
		const refreshTags = vi.spyOn(awgTagStore, 'refetch');
		const add = vi.spyOn(api, 'addAWGOutbound').mockResolvedValue(undefined);
		const panel = await openTargetListbox();
		expect(optionLabels(panel)).toContain('WARP HEL (opkgtun10)');
		await fireEvent.click(screen.getByText('WARP HEL (opkgtun10)'));
		expect(add).not.toHaveBeenCalled();
		const link = await screen.findByRole('button', { name: m.autolist_link_awg({ iface: 'opkgtun10' }) });
		vi.mocked(api.getAWGTags).mockResolvedValue([{ tag: 'awg-opkgtun10', label: 'WARP HEL', kind: 'managed', iface: 'opkgtun10' }]);
		await fireEvent.click(link);
		expect(add).toHaveBeenCalledWith({ tag: 'awg-opkgtun10', bind_interface: 'opkgtun10' });
		await waitFor(() => expect(refreshTags).toHaveBeenCalled());
		await waitFor(() => expect(screen.queryByText(m.autolist_link_required())).toBeNull());
	});

	it('offers the managed AWG interface (opkgtun) even when all-interfaces lacks it', async () => {
		const panel = await openTargetListbox({
			awgTags: [{ tag: 'awg', label: 'Amnezia WG', kind: 'managed', iface: 'opkgtun0' }],
			ifaces: [{ name: 'ppp0', label: 'Home ISP', up: true, securityLevel: 'public' }],
		});

		// opkgtun0 пришёл из каталога AWGM, а не из all-interfaces, и стоит раньше WAN.
		const labels = optionLabels(panel);
		expect(labels).toContain('Amnezia WG (opkgtun0)');
		expect(labels.indexOf('Amnezia WG (opkgtun0)')).toBeLessThan(labels.indexOf('Home ISP (ppp0)'));
		// Источник опции — в description: «AWG-туннель» против «прямое подключение».
		const byLabel = (label: string) =>
			Array.from(panel.querySelectorAll('.option')).find((el) => el.querySelector('.option-label')?.textContent === label);
		expect(byLabel('Amnezia WG (opkgtun0)')?.querySelector('.option-desc')?.textContent).toBe(m.autolist_cfg_target_kind_awg());
		expect(byLabel('Home ISP (ppp0)')?.querySelector('.option-desc')?.textContent).toBe(m.autolist_cfg_target_kind_wan());
	});

	it('lists running standalone sing-box tunnels and enabled subscriptions after AWG entries', async () => {
		const panel = await openTargetListbox({
			awgTags: [{ tag: 'awg', label: 'Amnezia WG', kind: 'managed', iface: 'opkgtun0' }],
			singboxTunnels: [
				{ tag: 'vless-de', running: true, kernelInterface: 'tun-vless', connectivity: { connected: false, latency: null } },
				{ tag: 'ss-down', running: false, kernelInterface: 'tun-ss', connectivity: { connected: false, latency: null } },
			] as never,
			subscriptions: [
				subscription({ label: 'Provider A', proxyIndex: 0, enabled: true }),
				subscription({ label: 'Provider B', proxyIndex: 1, enabled: false }),
			] as never,
			ifaces: [],
		});

		const labels = optionLabels(panel);
		// running=false standalone не попадает.
		expect(labels).not.toContain('tun-ss');
		// Выключенная подписка не попадает.
		expect(labels).not.toContain('Provider B (t2s1)');
		// Порядок: AWG, standalone (Label + iface), подписка; в хвосте —
		// сохранённая цель nwg0 из fullConfig.
		expect(labels).toEqual(['Amnezia WG (opkgtun0)', 'vless-de (tun-vless)', 'Provider A (t2s0)', 'nwg0']);
	});

	it('keeps the saved targetInterface in the list when no catalog source knows it', async () => {
		const panel = await openTargetListbox({ targetInterface: 'nwg0' });

		// «Хвост» текущего значения — страховка от потери сохранённой цели.
		expect(optionLabels(panel)).toEqual(['nwg0']);
	});

	it('deduplicates by interface name: first source wins, duplicate label fills a gap', async () => {
		const panel = await openTargetListbox({
			awgTags: [{ tag: 'awg', label: '', kind: 'managed', iface: 'opkgtun0' }],
			singboxTunnels: [
				{ tag: 'awg-dup', running: true, kernelInterface: 'opkgtun0', connectivity: { connected: false, latency: null } },
				{ tag: 'vless-de', running: true, kernelInterface: 'tun-vless', connectivity: { connected: false, latency: null } },
			] as never,
			ifaces: [
				{ name: 'tun-vless', label: 'VLESS duplicate', up: true, securityLevel: 'public' },
				{ name: 'ppp0', label: 'Home ISP', up: true, securityLevel: 'public' },
			],
		});

		const labels = optionLabels(panel);
		// Ровно по одной опции на имя интерфейса.
		expect(labels.filter((l) => l.includes('opkgtun0'))).toHaveLength(1);
		expect(labels.filter((l) => l.includes('tun-vless'))).toHaveLength(1);
		// Первый источник (AWG) выигрывает; его пустой label заполнен тегом
		// дубликата-standalone. WAN-дубликат tun-vless не создаёт второй опции.
		expect(labels).toEqual(['awg-dup (opkgtun0)', 'vless-de (tun-vless)', 'Home ISP (ppp0)', 'nwg0']);
	});
});

describe('AutolistTab — setup required', () => {
	it('keeps the wizard selection when creating a missing AWG outbound', async () => {
		const setupStatus: AutolistStatus = { ...runningStatus, running: false, enabled: true, setupRequired: true };
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(setupStatus);
		vi.spyOn(api, 'getAutolistConfig').mockResolvedValue({ ...fullConfig, targetInterface: '' });
		emptyResources();
		vi.spyOn(api, 'getAWGOutboundInterfaces').mockResolvedValue([
			{ name: 'opkgtun10', label: 'WARP HEL', kind: 'managed', up: true },
		]);
		const refreshTags = vi.spyOn(awgTagStore, 'refetch');
		const add = vi.spyOn(api, 'addAWGOutbound').mockResolvedValue(undefined);

		render(AutolistTab);
		await fireEvent.click(await screen.findByRole('button', { name: m.autolist_setup_start() }));
		await fireEvent.click(await screen.findByText(m.autolist_cfg_target_placeholder()));
		await fireEvent.click(await screen.findByText('WARP HEL (opkgtun10)'));
		const next = () => screen.getByRole('button', { name: m.proxy_wizard_next() });
		expect(next().hasAttribute('disabled')).toBe(true);
		const link = await screen.findByRole('button', { name: m.autolist_link_awg({ iface: 'opkgtun10' }) });
		vi.mocked(api.getAWGTags).mockResolvedValue([{ tag: 'awg-opkgtun10', label: 'WARP HEL', kind: 'managed', iface: 'opkgtun10' }]);
		await fireEvent.click(link);
		expect(add).toHaveBeenCalledWith({ tag: 'awg-opkgtun10', bind_interface: 'opkgtun10' });
		await waitFor(() => expect(refreshTags).toHaveBeenCalled());
		await waitFor(() => expect(next().hasAttribute('disabled')).toBe(false));
		expect(screen.getByText('WARP HEL (opkgtun10)')).toBeTruthy();
	});

	it('shows the setup card with the wizard launch instead of the usual stopped content', async () => {
		const setupStatus: AutolistStatus = { ...runningStatus, running: false, enabled: true, setupRequired: true };
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(setupStatus);
		vi.spyOn(api, 'getAutolistConfig').mockResolvedValue({ ...fullConfig, targetInterface: '' });
		emptyResources();

		render(AutolistTab);
		await screen.findByText(m.autolist_setup_title());
		// Обычный stopped-контент не показан.
		expect(screen.queryByText(m.autolist_not_running())).toBeNull();
		expect(screen.queryByRole('button', { name: m.autolist_settings() })).toBeNull();

		await fireEvent.click(await screen.findByRole('button', { name: m.autolist_setup_start() }));
		// Wizard открылся и запросил конфиг.
		await vi.waitFor(() => expect(api.getAutolistConfig).toHaveBeenCalled());
		await screen.findByText(m.autolist_wizard_title());
	});
});

describe('AutolistTab — paged lists', () => {
	it('loads totals for inactive tabs on the initial render', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		vi.spyOn(api, 'listAutolist').mockImplementation(async (kind, opts) => ({
			...emptyPage,
			total: kind === 'history' ? 303 : opts?.state === 'added' ? 304 : 0,
		}));

		render(AutolistTab);
		await vi.waitFor(() => {
			expect(screen.getByRole('button', { name: new RegExp(regexEscape(m.autolist_view_added())) }).textContent).toContain('304');
			expect(screen.getByRole('button', { name: new RegExp(regexEscape(m.autolist_view_history())) }).textContent).toContain('303');
		});
	});

	it('loads the first page, shows the total in the tab badge and appends the next page without duplicates', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		const first = candidate();
		const second = candidate({ id: 'domain|second.example|tcp|443', target: { domain: 'second.example', network: 'tcp', port: 443 } });
		vi.spyOn(api, 'listAutolist')
			.mockResolvedValueOnce({ items: [first], total: 2, nextCursor: 'cur-2', hasMore: true })
			// «Окно» сместилось между страницами: первая запись повторяется.
			.mockResolvedValue({ items: [first, second], total: 2, hasMore: false });

		render(AutolistTab);
		await screen.findByText('example.com');
		expect(screen.getByRole('button', { name: new RegExp(regexEscape(m.autolist_view_candidates())) }).textContent).toContain('2');

		await fireEvent.click(screen.getByRole('button', { name: m.autolist_show_more() }));
		await screen.findByText('second.example');
		// Дубль первой записи не добавлен.
		expect(screen.getAllByText('example.com')).toHaveLength(1);
		expect(vi.mocked(api.listAutolist).mock.calls).toContainEqual([
			'candidates',
			expect.objectContaining({ cursor: 'cur-2', limit: 128 }),
		]);
	});

	it('resets to the first page when the search query changes (backend q)', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		vi.spyOn(api, 'listAutolist').mockResolvedValue({ items: [candidate()], total: 1, hasMore: false });

		render(AutolistTab);
		await screen.findByText('example.com');
		await fireEvent.input(screen.getByLabelText(m.autolist_search_placeholder()), { target: { value: 'bank' } });

		await vi.waitFor(() =>
			expect(vi.mocked(api.listAutolist).mock.calls.at(-1)?.[1]).toEqual(expect.objectContaining({ q: 'bank', cursor: '' })),
		);
	});

	it('offers a retry when the list request fails', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		vi.spyOn(api, 'listAutolist').mockRejectedValue(new Error('satellite is not answering'));

		render(AutolistTab);
		await screen.findByText(m.autolist_list_loading_error());

		vi.mocked(api.listAutolist).mockResolvedValue({ items: [candidate()], total: 1, hasMore: false });
		await fireEvent.click(screen.getByRole('button', { name: m.common_retry() }));
		await screen.findByText('example.com');
	});

	it('marks a failed candidate with a red border and keeps lastError inside check details only', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		mockCandidateList([candidate({ lastError: 'AWGM вернул HTTP 500: locked' })]);

		render(AutolistTab);
		await screen.findByText('example.com');
		const card = screen.getByText('example.com').closest('.card') as HTMLElement;
		expect(card.className).toContain('autolist-card-error');

		// Текст ошибки — только внутри раскрываемого блока «Подробности проверки».
		await fireEvent.click(screen.getByText(m.autolist_details()));
		const err = screen.getByText(/AWGM вернул HTTP 500: locked/);
		expect(err.closest('details')).toBeTruthy();
	});
});

describe('AutolistTab — settings gating', () => {
	it('blocks saving until an explicit tunnel is chosen', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		vi.spyOn(api, 'getAutolistConfig').mockResolvedValue({ ...fullConfig, targetInterface: '' });
		emptyResources();
		const save = vi.spyOn(api, 'setAutolistConfig').mockResolvedValue();

		render(AutolistTab);
		await fireEvent.click(await screen.findByRole('button', { name: m.autolist_settings() }));
		const saveButton = await screen.findByRole('button', { name: m.common_save() });
		expect(saveButton.hasAttribute('disabled')).toBe(true);
		expect(screen.getByText(m.autolist_cfg_target_required())).toBeTruthy();
		await fireEvent.click(saveButton);
		expect(save).not.toHaveBeenCalled();
	});

	it('requires the risk acknowledgement before enabling auto-add from settings', async () => {
		vi.spyOn(api, 'getAutolistStatus').mockResolvedValue(runningStatus);
		vi.spyOn(api, 'getAutolistConfig').mockResolvedValue(fullConfig);
		emptyResources();
		const save = vi.spyOn(api, 'setAutolistConfig').mockResolvedValue();

		render(AutolistTab);
		await fireEvent.click(await screen.findByRole('button', { name: m.autolist_settings() }));
		const autoToggle = await screen.findByRole('checkbox', { name: m.autolist_cfg_auto() });
		await fireEvent.click(autoToggle);

		const confirmButton = screen.getByRole('button', { name: m.autolist_auto_confirm_yes() });
		expect(confirmButton.hasAttribute('disabled')).toBe(true);
		// Тот же список рисков, что и в мастере.
		expect(screen.getByText(m.autolist_risks_title())).toBeTruthy();
		await fireEvent.click(screen.getByRole('checkbox', { name: m.autolist_risks_ack() }));
		expect(confirmButton.hasAttribute('disabled')).toBe(false);

		await fireEvent.click(confirmButton);
		await vi.waitFor(() => expect(save).toHaveBeenCalledTimes(1));
		expect((save.mock.calls[0][0]).autoAdd).toBe(true);
	});
});
