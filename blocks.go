package main

import (
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"html/template"
	"strconv"
	"strings"

	"golang.org/x/net/html"
	"golang.org/x/net/html/atom"
)

// annotateBlocks marks commentable content blocks in local article HTML with
// deterministic content-based IDs and metadata.
func annotateBlocks(body template.HTML) (template.HTML, error) {
	ctx := &html.Node{
		Type:     html.ElementNode,
		DataAtom: atom.Body,
		Data:     "body",
	}
	nodes, err := html.ParseFragment(bytes.NewReader([]byte(body)), ctx)
	if err != nil {
		return "", err
	}

	tagger := &blockTagger{seen: make(map[string]int)}
	for _, node := range nodes {
		tagger.walk(node)
	}

	var out bytes.Buffer
	for _, node := range nodes {
		if err := html.Render(&out, node); err != nil {
			return "", err
		}
	}
	return template.HTML(out.String()), nil
}

type blockTagger struct {
	heading string
	index   int
	seen    map[string]int
}

func (t *blockTagger) walk(node *html.Node) {
	if node.Type != html.ElementNode {
		return
	}
	switch node.Data {
	case "h1", "h2", "h3", "h4", "h5", "h6":
		if text := normalizeBlockText(collectText(node, false)); text != "" {
			t.mark(node, "heading", text)
		}
		if id := getAttr(node, "id"); id != "" {
			t.heading = id
		}
		return
	case "div":
		if hasClass(node, "footnotes") {
			return
		}
		for child := node.FirstChild; child != nil; child = child.NextSibling {
			t.walk(child)
		}
		return
	case "ul", "ol":
		for child := node.FirstChild; child != nil; child = child.NextSibling {
			t.walk(child)
		}
		return
	case "li":
		if text := normalizeBlockText(collectText(node, true)); text != "" {
			t.mark(node, "list-item", text)
		} else if kind, key, ok := singleMediaChild(node); ok {
			t.mark(node, kind, key)
		}
		// Recurse only into nested lists so sub-bullets become independent blocks
		// without double-tagging loose-list paragraphs inside this item.
		for child := node.FirstChild; child != nil; child = child.NextSibling {
			if child.Type == html.ElementNode && (child.Data == "ul" || child.Data == "ol") {
				t.walk(child)
			}
		}
		return
	case "blockquote":
		if text := normalizeBlockText(collectText(node, false)); text != "" {
			t.mark(node, "blockquote", text)
		}
		return
	case "pre":
		kind := "code"
		if isMermaidPre(node) {
			kind = "diagram"
		}
		content := strings.TrimSpace(strings.ReplaceAll(collectText(node, false), "\r\n", "\n"))
		if content != "" {
			t.mark(node, kind, content)
		}
		return
	case "p":
		if kind, key, ok := singleMediaChild(node); ok {
			t.mark(node, kind, key)
			return
		}
		if text := normalizeBlockText(collectText(node, false)); text != "" {
			t.mark(node, "paragraph", text)
		}
		return
	case "table":
		if text := normalizeBlockText(collectText(node, false)); text != "" {
			t.mark(node, "table", text)
		}
		return
	case "figure":
		if kind, key, ok := firstMediaKey(node); ok {
			t.mark(node, kind, key)
			return
		}
		if text := normalizeBlockText(collectText(node, false)); text != "" {
			t.mark(node, "figure", text)
		}
		return
	case "img":
		if src := strings.TrimSpace(getAttr(node, "src")); src != "" {
			t.mark(node, "image", src)
		}
		return
	case "video", "iframe", "audio":
		if key := mediaElementKey(node); key != "" {
			t.mark(node, "media", key)
		}
		return
	}
}

func (t *blockTagger) mark(node *html.Node, kind, content string) {
	sum := sha256.Sum256([]byte(kind + "\x00" + content))
	baseID := hex.EncodeToString(sum[:6])
	t.seen[baseID]++
	id := baseID
	if n := t.seen[baseID]; n > 1 {
		id = fmt.Sprintf("%s-%d", baseID, n)
	}
	setAttr(node, "data-block-id", id)
	setAttr(node, "data-block-kind", kind)
	setAttr(node, "data-block-index", strconv.Itoa(t.index))
	if t.heading != "" {
		setAttr(node, "data-block-heading", t.heading)
	}
	t.index++
}

func collectText(node *html.Node, skipNestedLists bool) string {
	var buf strings.Builder
	var visit func(*html.Node)
	visit = func(n *html.Node) {
		switch n.Type {
		case html.TextNode:
			buf.WriteString(n.Data)
		case html.ElementNode:
			if n.Data == "script" || n.Data == "style" {
				return
			}
			if skipNestedLists && (n.Data == "ul" || n.Data == "ol") {
				return
			}
			if n.Data == "br" {
				buf.WriteByte(' ')
				return
			}
			for c := n.FirstChild; c != nil; c = c.NextSibling {
				visit(c)
			}
		}
	}
	for c := node.FirstChild; c != nil; c = c.NextSibling {
		visit(c)
	}
	return buf.String()
}

func normalizeBlockText(value string) string {
	return strings.ToLower(strings.Join(strings.Fields(value), " "))
}

func singleMediaChild(node *html.Node) (string, string, bool) {
	var sole *html.Node
	for c := node.FirstChild; c != nil; c = c.NextSibling {
		switch c.Type {
		case html.TextNode:
			if strings.TrimSpace(c.Data) != "" {
				return "", "", false
			}
		case html.ElementNode:
			if sole != nil {
				return "", "", false
			}
			sole = c
		}
	}
	if sole == nil {
		return "", "", false
	}
	if sole.Data == "a" {
		return singleMediaChild(sole)
	}
	if sole.Data == "img" {
		if src := strings.TrimSpace(getAttr(sole, "src")); src != "" {
			return "image", src, true
		}
	}
	if sole.Data == "video" || sole.Data == "iframe" || sole.Data == "audio" {
		if key := mediaElementKey(sole); key != "" {
			return "media", key, true
		}
	}
	return "", "", false
}

func firstMediaKey(node *html.Node) (string, string, bool) {
	for c := node.FirstChild; c != nil; c = c.NextSibling {
		if c.Type != html.ElementNode {
			continue
		}
		if c.Data == "img" {
			if src := strings.TrimSpace(getAttr(c, "src")); src != "" {
				return "image", src, true
			}
		}
		if c.Data == "video" || c.Data == "iframe" || c.Data == "audio" {
			if key := mediaElementKey(c); key != "" {
				return "media", key, true
			}
		}
		if kind, key, ok := firstMediaKey(c); ok {
			return kind, key, true
		}
	}
	return "", "", false
}

func mediaElementKey(node *html.Node) string {
	if src := strings.TrimSpace(getAttr(node, "src")); src != "" {
		return src
	}
	for c := node.FirstChild; c != nil; c = c.NextSibling {
		if c.Type == html.ElementNode && c.Data == "source" {
			if src := strings.TrimSpace(getAttr(c, "src")); src != "" {
				return src
			}
		}
	}
	return ""
}

func isMermaidPre(node *html.Node) bool {
	for c := node.FirstChild; c != nil; c = c.NextSibling {
		if c.Type == html.ElementNode && c.Data == "code" && hasClass(c, "language-mermaid") {
			return true
		}
	}
	return false
}

func getAttr(node *html.Node, key string) string {
	for _, a := range node.Attr {
		if a.Key == key {
			return a.Val
		}
	}
	return ""
}

func setAttr(node *html.Node, key, val string) {
	for i, a := range node.Attr {
		if a.Key == key {
			node.Attr[i].Val = val
			return
		}
	}
	node.Attr = append(node.Attr, html.Attribute{Key: key, Val: val})
}

func hasClass(node *html.Node, class string) bool {
	for _, item := range strings.Fields(getAttr(node, "class")) {
		if item == class {
			return true
		}
	}
	return false
}
