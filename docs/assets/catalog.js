'use strict';

for (const filter of document.querySelectorAll('.table-filter')) {
  const search = filter.querySelector('input');
  const platform = filter.querySelector('select');
  const status = filter.querySelector('[role=status]');
  const rows = [...filter.nextElementSibling.querySelectorAll('tbody tr')];

  function update() {
    const words = search.value.toLocaleLowerCase().split(/[^\p{L}\p{N}]+/u).filter(Boolean);
    const selected = platform?.value;
    let shown = 0;

    for (const row of rows) {
      const text = row.textContent.toLocaleLowerCase();
      const applies = !selected || row.dataset.platform.split(' ').includes(selected);
      row.hidden = !applies || !words.every(word => text.includes(word));
      if (!row.hidden) shown++;
    }

    status.textContent = shown ? `${shown} of ${rows.length}` : 'No matches';
  }

  search.addEventListener('input', update);
  platform?.addEventListener('change', update);
  filter.hidden = false;
  update();
}
