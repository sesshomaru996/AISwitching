'use strict';
const field = document.querySelector('#token');
const pin = document.querySelector('#pair');
const toggle = document.querySelector('.login-field button');
const methods = document.querySelector('.login-methods');
const error = document.querySelector('#login-error');
methods.hidden = false;
function selectLogin(pair) {
  field.form.hidden = pair;
  pin.form.hidden = !pair;
  methods.children[0].setAttribute('aria-pressed', !pair);
  methods.children[1].setAttribute('aria-pressed', pair);
}
methods.onclick = event => {
  if (event.target.tagName !== 'BUTTON') return;
  error.hidden = true;
  selectLogin(event.target === methods.children[1]);
};
toggle.hidden = false;
toggle.onclick = () => {
  field.type = field.type === 'password' ? 'text' : 'password';
  const hidden = field.type === 'password';
  toggle.textContent = window.RemoteUI?.t(hidden ? 'Hiện' : 'Ẩn', hidden ? 'Show' : 'Hide') || (hidden ? 'Hiện' : 'Ẩn');
};
pin.oninput = () => { pin.value = pin.value.replace(/\s/g, '').slice(0, 8); };
function applyLink() {
  const pairing = /^#pair=([0-9]{8})$/.exec(location.hash);
  const ticket = location.search === '?terminal' && /^#ticket=([0-9a-f-]{36})$/i.exec(location.hash);
  if (pairing || ticket) history.replaceState(null, '', location.pathname + location.search);
  field.form.action = field.form.getAttribute('action').split('#')[0] + (ticket ? ticket[0] : location.hash);
  pin.form.action = field.form.action;
  selectLogin(Boolean(pairing) || pin.form.dataset.pairing === 'true');
  if (pairing) {
    pin.value = pairing[1];
    pin.form.requestSubmit();
  } else if (ticket && error.hidden) {
    field.name = 'ticket';
    field.value = ticket[1];
    field.form.requestSubmit();
  }
}
window.addEventListener('hashchange', applyLink);
applyLink();
