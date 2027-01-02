const kind = document.querySelector('[name=kind]');
const sync = () => document.querySelectorAll('fieldset[data-for]').forEach(set => {
  set.disabled = set.hidden = !set.dataset.for.split(' ').includes(kind.value);
});
kind.addEventListener('change', sync);
sync();
