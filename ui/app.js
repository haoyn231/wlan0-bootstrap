document.addEventListener('DOMContentLoaded', () => {
  const serviceList = document.getElementById('service-list');
  const accessUpdated = document.getElementById('access-updated');
  const backendPill = document.getElementById('backend-pill');
  const wifiList = document.getElementById('wifi-list');
  const refreshBtn = document.getElementById('refresh-btn');
  const modal = document.getElementById('password-modal');
  const modalTitle = document.getElementById('modal-title');
  const passwordInput = document.getElementById('password-input');
  const connectForm = document.getElementById('connect-form');
  const connectionStatus = document.getElementById('connection-status');
  const connectBtn = document.getElementById('connect-btn');
  let selectedSsid = '';

  document.querySelectorAll('.tab').forEach(tab => {
    tab.addEventListener('click', () => {
      document.querySelectorAll('.tab').forEach(item => item.classList.toggle('active', item === tab));
      document.querySelectorAll('.view').forEach(view => view.classList.toggle('active', view.id === `${tab.dataset.view}-view`));
    });
  });

  async function updateOverview() {
    try {
      const response = await fetch('/api/v2/overview', { cache: 'no-store' });
      if (!response.ok) throw new Error(`HTTP ${response.status}`);
      const overview = await response.json();
      renderBackend(overview.network.observed.backend);
      renderAccess(overview.access);
      renderNetwork(overview.network, overview.provisioning);
      renderConnectProgress(overview);
    } catch (error) {
      backendPill.className = 'pill bad';
      backendPill.textContent = '管理服务暂不可达';
    }
  }

  function renderBackend(backend) {
    if (backend.available) {
      backendPill.className = 'pill good';
      backendPill.textContent = '网络后端可用';
    } else if (backend.initializing) {
      backendPill.className = 'pill neutral';
      backendPill.textContent = '正在初始化网络';
    } else {
      backendPill.className = 'pill bad';
      backendPill.textContent = '网络功能已降级';
    }
  }

  function renderAccess(access) {
    accessUpdated.textContent = access.updated_at ? `更新于 ${new Date(access.updated_at * 1000).toLocaleTimeString()}` : '';
    const services = Array.isArray(access.services) ? [...access.services] : [];
    services.sort((a, b) => Number(Boolean(b.primary)) - Number(Boolean(a.primary)));
    if (!services.length) {
      serviceList.innerHTML = '<div class="empty">尚未配置业务服务。管理页仍可正常使用。</div>';
      return;
    }
    serviceList.innerHTML = services.map(service => serviceHtml(service)).join('');
    bindCopyButtons();
  }

  function serviceHtml(service) {
    const preferred = service.preferred_url;
    const candidates = Array.isArray(service.candidates) ? service.candidates : [];
    return `
      <article class="service-card ${service.primary ? 'primary-service' : ''}">
        <div class="service-header">
          <div>
            <div class="service-name">${escapeHtml(service.name || service.id)}</div>
            <div class="health ${escapeAttr(service.health)}">${healthLabel(service.health)}</div>
          </div>
          ${service.primary ? '<span class="badge">主服务</span>' : ''}
        </div>
        <div class="preferred-row">
          ${preferred
            ? `<a href="${escapeAttr(preferred)}" class="preferred-link">${escapeHtml(preferred)}</a><button class="copy" data-copy="${escapeAttr(preferred)}">复制</button>`
            : '<span class="muted">没有可用主链接</span>'}
        </div>
        ${preferred && service.primary ? `<img class="qr" src="/api/v2/qr?url=${encodeURIComponent(preferred)}" alt="主链接二维码">` : ''}
        <details>
          <summary>查看 ${candidates.length} 个候选链路</summary>
          <div class="candidate-list">${candidates.map(candidateHtml).join('')}</div>
        </details>
      </article>`;
  }

  function candidateHtml(candidate) {
    const detail = [candidate.interface, candidate.latency_ms != null ? `${candidate.latency_ms} ms` : '', candidate.error || '']
      .filter(Boolean).join(' · ');
    return `<div class="candidate">
      <span class="candidate-kind">${linkLabel(candidate.kind)}</span>
      <div><a href="${escapeAttr(candidate.url)}">${escapeHtml(candidate.url)}</a><small>${escapeHtml(detail)}</small></div>
      <span class="dot ${escapeAttr(candidate.health)}" title="${escapeAttr(candidate.health)}"></span>
    </div>`;
  }

  function renderNetwork(network, provisioning) {
    const desired = network.desired;
    const observed = network.observed;
    document.getElementById('sta-state').textContent = `${desired.sta_enabled ? '启用' : '关闭'} / ${stateLabel(observed.station.state)}`;
    document.getElementById('sta-detail').textContent = [observed.station.ssid, observed.station.address, `${observed.sta_leases.length} 个 lease`].filter(Boolean).join(' · ');
    document.getElementById('ap-state').textContent = `${desired.business_ap_enabled ? '启用' : '关闭'} / ${observed.ap.running ? linkLabel(observed.ap.role) : '未运行'}`;
    document.getElementById('ap-detail').textContent = [observed.ap.ssid, observed.ap.address, observed.ap.interface].filter(Boolean).join(' · ');
    document.getElementById('provisioning-state').textContent = provisioning.active ? '进行中' : '未启动';
    document.getElementById('provisioning-detail').textContent = provisioning.mode ? `模式：${stateLabel(provisioning.mode)}` : '';
    const error = observed.last_error || observed.backend.error || provisioning.last_error;
    const errorBox = document.getElementById('network-error');
    errorBox.classList.toggle('hidden', !error);
    errorBox.textContent = error ? `${error.reason}: ${error.message}` : '';
  }

  async function scanNetworks() {
    refreshBtn.disabled = true;
    wifiList.innerHTML = '<div class="empty"><span class="spinner"></span>正在扫描…</div>';
    try {
      const response = await fetch('/api/v2/network/scan', { method: 'POST' });
      const body = await response.json().catch(() => ({}));
      if (!response.ok) throw new Error(body.message || `HTTP ${response.status}`);
      renderWifi(body);
    } catch (error) {
      wifiList.innerHTML = `<div class="notice error">扫描失败：${escapeHtml(error.message)}</div>`;
    } finally {
      refreshBtn.disabled = false;
    }
  }

  function renderWifi(networks) {
    if (!Array.isArray(networks) || !networks.length) {
      wifiList.innerHTML = '<div class="empty">没有发现 Wi‑Fi。</div>';
      return;
    }
    wifiList.innerHTML = networks.map(network => `
      <button class="wifi-item" data-ssid="${escapeAttr(network.ssid)}" data-open="${network.security === 'Open'}">
        <img src="assets/wifi.svg" alt="">
        <span><strong>${escapeHtml(network.ssid)}</strong><small>${escapeHtml(network.security || 'Unknown')}</small></span>
        <b>${Number(network.signal || 0)}%</b>
      </button>`).join('');
    wifiList.querySelectorAll('.wifi-item').forEach(item => item.addEventListener('click', () => {
      selectedSsid = item.dataset.ssid || '';
      if (item.dataset.open === 'true') connect(selectedSsid, '');
      else openModal(selectedSsid);
    }));
  }

  function openModal(ssid) {
    modalTitle.textContent = `连接 ${ssid}`;
    passwordInput.value = '';
    connectionStatus.textContent = '';
    modal.classList.add('open');
    modal.setAttribute('aria-hidden', 'false');
    setTimeout(() => passwordInput.focus(), 50);
  }

  function closeModal() {
    modal.classList.remove('open');
    modal.setAttribute('aria-hidden', 'true');
  }

  async function connect(ssid, password) {
    connectBtn.disabled = true;
    connectionStatus.textContent = '正在提交连接请求…';
    try {
      const response = await fetch('/api/v2/network/connect', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ ssid, password })
      });
      const body = await response.json().catch(() => ({}));
      if (!response.ok) throw new Error(body.message || `HTTP ${response.status}`);
      connectionStatus.textContent = '请求已接收，正在关联并获取地址…';
    } catch (error) {
      connectionStatus.textContent = `连接请求失败：${error.message}`;
      connectBtn.disabled = false;
    }
  }

  function renderConnectProgress(overview) {
    if (!modal.classList.contains('open')) return;
    const station = overview.network.observed.station;
    const error = overview.network.observed.last_error || overview.provisioning.last_error;
    if (station.state === 'connected') {
      connectionStatus.textContent = `已连接 ${station.ssid || selectedSsid}${station.address ? `，地址 ${station.address}` : ''}`;
      setTimeout(closeModal, 1200);
    } else if (error) {
      connectionStatus.textContent = `连接失败：${error.message}`;
      connectBtn.disabled = false;
    }
  }

  function bindCopyButtons() {
    document.querySelectorAll('[data-copy]').forEach(button => button.addEventListener('click', async () => {
      try {
        await navigator.clipboard.writeText(button.dataset.copy || '');
        button.textContent = '已复制';
      } catch (_) {
        button.textContent = '复制失败';
      }
      setTimeout(() => { button.textContent = '复制'; }, 1000);
    }));
  }

  function healthLabel(value) {
    return ({ healthy: '健康', degraded: '需客户端验证', unhealthy: '不可用', unknown: '未知' })[value] || value;
  }
  function linkLabel(value) {
    return ({ business_ap: '业务 AP', provisioning_ap: '配网 AP', station: 'STA', ethernet: '有线', usb: 'USB', mdns: 'mDNS', adb: 'ADB', business: '业务 AP', provisioning: '配网 AP' })[value] || value || '未知';
  }
  function stateLabel(value) {
    return ({ disabled: '关闭', disconnected: '未连接', scanning: '扫描中', connecting: '连接中', connected: '已连接', error: '错误', concurrent: 'AP+STA 并发', time_division: '单接口时分' })[value] || value;
  }
  function escapeHtml(value) {
    return String(value).replace(/[&<>"']/g, char => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[char]);
  }
  function escapeAttr(value) { return escapeHtml(value); }

  refreshBtn.addEventListener('click', scanNetworks);
  connectForm.addEventListener('submit', event => {
    event.preventDefault();
    connect(selectedSsid, passwordInput.value || '');
  });
  document.getElementById('cancel-btn').addEventListener('click', closeModal);
  document.getElementById('modal-close').addEventListener('click', closeModal);
  updateOverview();
  setInterval(updateOverview, 2000);
});
