const chosen = () => (document.querySelector('[name=kind]:checked') || document.querySelector('select[name=kind]')).value;
const sync = () => {
  const kind = chosen();
  document.querySelectorAll('fieldset[data-for]').forEach(set => {
    set.disabled = set.hidden = !set.dataset.for.split(' ').includes(kind);
  });
  const into = document.querySelector('[name=direction][value=in]');
  const out = document.querySelector('[name=direction][value=out]');
  if (!into) return;
  into.disabled = kind === 'transfer';
  out.disabled = kind === 'income';
  (kind === 'income' ? into : out).checked = true;
};
document.querySelectorAll('[name=kind]').forEach(el => el.addEventListener('change', sync));
sync();
