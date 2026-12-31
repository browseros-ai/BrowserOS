/**
 * Self-contained HTML fixtures, served to the browser as `data:` URLs so browser scenarios are
 * repeatable with no network and no external site. `page.goto` accepts data URLs (agent.d.ts).
 */

const TABLE_HTML = `<!doctype html><html><head><title>Bench table</title></head><body>
<h1>Results</h1>
<table id="results">
<thead><tr><th>Name</th><th>Role</th><th>City</th></tr></thead>
<tbody>
<tr><td>Ada Lovelace</td><td>Engineer</td><td>London</td></tr>
<tr><td>Grace Hopper</td><td>Admiral</td><td>New York</td></tr>
<tr><td>Alan Turing</td><td>Mathematician</td><td>London</td></tr>
<tr><td>Katherine Johnson</td><td>Analyst</td><td>Hampton</td></tr>
<tr><td>Edsger Dijkstra</td><td>Professor</td><td>Austin</td></tr>
<tr><td>Barbara Liskov</td><td>Professor</td><td>Cambridge</td></tr>
</tbody>
</table>
<p><a id="more" href="#more">More information</a></p>
</body></html>`

const FORM_HTML = `<!doctype html><html><head><title>Bench form</title></head><body>
<h1>Sign up</h1>
<form id="signup">
<p><label for="name">Name</label><input id="name" name="name" type="text"></p>
<p><label for="email">Email</label><input id="email" name="email" type="email"></p>
<p><label for="country">Country</label>
<select id="country" name="country"><option value="US">United States</option><option value="UK">United Kingdom</option><option value="IN">India</option></select></p>
<p><label><input id="subscribe" name="subscribe" type="checkbox"> Subscribe</label></p>
<p><label for="notes">Notes</label><textarea id="notes" name="notes"></textarea></p>
<p><button type="submit">Submit</button></p>
</form>
<div id="status">idle</div>
<script>
document.getElementById('signup').addEventListener('submit', function (event) {
  event.preventDefault();
  var name = document.getElementById('name').value;
  document.getElementById('status').textContent = 'submitted: ' + name;
});
</script>
</body></html>`

const LINKS_HTML = `<!doctype html><html><head><title>Bench links</title></head><body>
<h1>Links</h1>
<ul id="items">
<li><a href="https://example.com/one">First result</a></li>
<li><a href="https://example.com/two">Second result</a></li>
<li><a href="https://example.com/three">Third result</a></li>
<li><a href="https://example.com/four">Fourth result</a></li>
<li><a href="https://example.com/five">Fifth result</a></li>
<li><a href="https://example.com/six">Sixth result</a></li>
<li><a href="https://example.com/seven">Seventh result</a></li>
<li><a href="https://example.com/eight">Eighth result</a></li>
</ul>
</body></html>`

export function dataUrl(html: string): string {
  return `data:text/html;charset=utf-8,${encodeURIComponent(html)}`
}

export const FIXTURES = {
  'fixture.table': dataUrl(TABLE_HTML),
  'fixture.form': dataUrl(FORM_HTML),
  'fixture.links': dataUrl(LINKS_HTML),
} as const

export const FIXTURE_HTML = {
  table: TABLE_HTML,
  form: FORM_HTML,
  links: LINKS_HTML,
} as const
