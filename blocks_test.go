package main

import (
	"html/template"
	"strings"
	"testing"
)

func TestAnnotateBlocks(t *testing.T) {
	input := template.HTML(`<p>Intro paragraph.</p>
<h2 id="details">Details</h2>
<p><img src="/assets/photo.png" alt="photo"></p>
<ul>
  <li>Parent item<ul><li>Child item</li></ul></li>
  <li>Second item</li>
</ul>
<blockquote><p>Quoted line one.</p><p>Quoted line two.</p></blockquote>
<pre><code class="language-go">fmt.Println("hi")</code></pre>
<pre><code class="language-mermaid">flowchart LR
  A --> B</code></pre>
<p>Intro paragraph.</p>
<div class="footnotes"><ol><li id="fn:1"><p>Footnote text.</p></li></ol></div>
`)

	got, err := annotateBlocks(input)
	if err != nil {
		t.Fatal(err)
	}
	out := string(got)

	for _, want := range []string{
		`data-block-kind="paragraph" data-block-index="0"`,
		`data-block-kind="heading" data-block-index="1"`,
		`data-block-kind="image" data-block-index="2" data-block-heading="details"`,
		`data-block-kind="list-item" data-block-index="3" data-block-heading="details"`,
		`data-block-kind="list-item" data-block-index="4" data-block-heading="details"`,
		`data-block-kind="list-item" data-block-index="5" data-block-heading="details"`,
		`data-block-kind="blockquote" data-block-index="6" data-block-heading="details"`,
		`data-block-kind="code" data-block-index="7" data-block-heading="details"`,
		`data-block-kind="diagram" data-block-index="8" data-block-heading="details"`,
		`-2" data-block-kind="paragraph" data-block-index="9" data-block-heading="details"`,
	} {
		if !strings.Contains(out, want) {
			t.Errorf("annotated HTML missing %q:\n%s", want, out)
		}
	}

	// Blockquote inner paragraphs and footnote items must not be tagged.
	if strings.Count(out, `data-block-id=`) != 10 {
		t.Errorf("expected exactly 10 tagged blocks, got %d:\n%s", strings.Count(out, `data-block-id=`), out)
	}
	if strings.Contains(out, `<li id="fn:1" data-block-id=`) {
		t.Errorf("footnote item should not be tagged:\n%s", out)
	}
}

func TestAnnotateBlocksNestedListHashStability(t *testing.T) {
	before, err := annotateBlocks(template.HTML(`<ul><li>Parent item<ul><li>Original child</li></ul></li></ul>`))
	if err != nil {
		t.Fatal(err)
	}
	after, err := annotateBlocks(template.HTML(`<ul><li>Parent item<ul><li>Edited child</li></ul></li></ul>`))
	if err != nil {
		t.Fatal(err)
	}
	extractFirstID := func(s string) string {
		marker := `data-block-id="`
		i := strings.Index(s, marker)
		if i < 0 {
			return ""
		}
		rest := s[i+len(marker):]
		return rest[:strings.IndexByte(rest, '"')]
	}
	if extractFirstID(string(before)) != extractFirstID(string(after)) {
		t.Fatalf("editing child bullet changed parent block ID:\nbefore=%s\nafter=%s", before, after)
	}
}
