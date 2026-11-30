'use strict';

const form = document.querySelector('.search');
const input = form.querySelector('input');
const browse = document.querySelector('#browse');
const quickLinks = document.querySelector('.quick-links');
const results = document.querySelector('#results');
const matches = document.querySelector('#matches');
const status = document.querySelector('#search-status');
const headings = [...browse.querySelectorAll('.guide-list a')].map(link => ({
  slug: link.getAttribute('href').slice(0, -1),
  title: link.querySelector('strong').textContent,
  summary: link.querySelector('span').textContent
}));
let articles = headings;
let loading;

function normalize(text) {
  return text.toLowerCase().normalize('NFKD').replace(/\p{Diacritic}/gu, '').replace(/[^\p{L}\p{N}]+/gu, ' ').trim();
}

function render() {
  const query = input.value.trim();
  const terms = normalize(query).split(' ').filter(Boolean);
  browse.hidden = terms.length > 0;
  quickLinks.hidden = browse.hidden;
  results.hidden = !browse.hidden;
  if (!terms.length) return;

  const ranked = articles.map(article => {
    const title = normalize(article.title);
    const summary = normalize(article.summary);
    const keywords = normalize(article.keywords ?? '');
    const text = normalize(article.body ?? '');
    const score = terms.reduce((total, term) => {
      if (total < 0) return total;
      if (title.includes(term)) return total + 8;
      if (keywords.includes(term)) return total + 5;
      if (summary.includes(term)) return total + 3;
      if (text.includes(term)) return total + 1;
      return -1;
    }, 0);
    return {article, score: score < 0 ? score : score + (title.includes(terms.join(' ')) ? 12 : 0)};
  }).filter(result => result.score > 0).sort((first, second) =>
    second.score - first.score || first.article.title.localeCompare(second.article.title)
  );

  matches.replaceChildren(...ranked.map(({article}) => {
    const item = document.createElement('li');
    const link = document.createElement('a');
    const title = document.createElement('strong');
    const summary = document.createElement('span');
    link.href = article.slug + '/';
    title.textContent = article.title;
    summary.textContent = article.summary;
    link.append(title, summary);
    item.append(link);
    return item;
  }));
  status.textContent = ranked.length ? ranked.length + (ranked.length === 1 ? ' guide' : ' guides') : 'No matching guides. Try a game, device, or a shorter phrase.';
}

function search() {
  if (!loading && input.value.trim()) {
    loading = fetch('search.json')
      .then(response => {
        if (!response.ok) throw new Error('Search index unavailable');
        return response.json();
      })
      .then(index => { articles = index; render(); })
      .catch(() => { loading = undefined; });
  }
  const url = new URL(location.href);
  if (input.value.trim()) url.searchParams.set('q', input.value.trim());
  else url.searchParams.delete('q');
  history.replaceState(null, '', url);
  render();
}

form.hidden = false;
form.addEventListener('submit', event => { event.preventDefault(); search(); });
form.addEventListener('reset', event => {
  event.preventDefault();
  input.value = '';
  search();
  input.focus();
});
input.addEventListener('input', search);
input.value = new URL(location.href).searchParams.get('q') ?? '';
search();
