package main

import (
	"bytes"
	"crypto/sha256"
	"fmt"
	"io/fs"
	"log"
	"mime"
	"net/http"
	"os"
	"path"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"github.com/joho/godotenv"
)

// fingerprint detects file additions, edits, and deletions without a platform-specific watcher.
func fingerprint(root string) (string, error) {
	h := sha256.New()
	for _, file := range []string{contentDir(root), filepath.Join(root, "public"), filepath.Join(root, "templates", "layout.html"), filepath.Join(root, "site.yaml")} {
		if _, err := os.Stat(file); os.IsNotExist(err) && file == filepath.Join(root, "public") {
			continue
		} else if err != nil {
			return "", err
		}
		if err := filepath.WalkDir(file, func(p string, d fs.DirEntry, err error) error {
			if err != nil {
				return err
			}
			info, err := d.Info()
			if err != nil {
				return err
			}
			fmt.Fprintf(h, "%s\x00%d\x00%d\x00%d\n", p, info.Size(), info.ModTime().UnixNano(), info.Mode())
			return nil
		}); err != nil {
			return "", err
		}
	}
	return fmt.Sprintf("%x", h.Sum(nil)), nil
}

func redirectDirectory(w http.ResponseWriter, r *http.Request, url string) {
	destination := url + "/"
	if r.URL.RawQuery != "" {
		destination += "?" + r.URL.RawQuery
	}
	http.Redirect(w, r, destination, http.StatusMovedPermanently)
}

const agentationScript = `<script type="module">import React from "https://esm.sh/react@19.3.1";import { createRoot } from "https://esm.sh/react-dom@19.3.1/client";import { Agentation } from "https://esm.sh/agentation@3.1.2?deps=react@19.3.1,react-dom@19.3.1";const host=document.createElement("div");host.id="__agentation-root";document.body.appendChild(host);createRoot(host).render(React.createElement(Agentation));</script>`

const devAuthSwitcherSnippet = `<style id="__dev-auth-switcher-style">#__dev-auth-switcher{position:fixed;left:12px;bottom:12px;z-index:2147483000;display:inline-flex;align-items:center;gap:4px;font:12px/1.2 ui-monospace,SFMono-Regular,Menlo,monospace;color:var(--c-text);background:var(--c-background);border:1px solid var(--c-second);border-radius:999px;padding:4px 8px;box-shadow:0 2px 8px rgba(0,0,0,.15);}#__dev-auth-switcher button{font:inherit;color:var(--c-text);background:transparent;border:1px solid transparent;border-radius:999px;padding:2px 7px;cursor:pointer;}#__dev-auth-switcher button[aria-pressed="true"]{background:var(--c-third);border-color:var(--c-main);}</style><script>(async()=>{const bar=document.createElement("div");bar.id="__dev-auth-switcher";bar.setAttribute("aria-label","Dev auth switcher");const label=document.createElement("span");label.textContent="dev:";bar.appendChild(label);let role="out";try{const res=await fetch("/api/dev/role",{cache:"no-store"});if(res.ok)role=(await res.json()).role||"out";}catch{}for(const item of [{id:"out",text:"signed out"},{id:"reader",text:"reader"},{id:"admin",text:"admin"}]){const btn=document.createElement("button");btn.type="button";btn.textContent=item.text;btn.setAttribute("aria-pressed",role===item.id?"true":"false");btn.addEventListener("click",async()=>{if(item.id==="out"){await fetch("/api/auth/logout",{method:"POST"});location.reload();return;}const returnTo=location.pathname+location.search;location.assign("/api/auth/login?as="+item.id+"&returnTo="+encodeURIComponent(returnTo));});bar.appendChild(btn);}document.body.appendChild(bar);})();</script>`

const blockInspectorSnippet = `<style id="__dev-block-inspector-style">article [data-block-id]:hover:not(:has([data-block-id]:hover)){background:color-mix(in srgb,var(--c-main) 20%,transparent);outline:2px dashed var(--c-second);outline-offset:4px;border-radius:4px;}#__dev-block-badge{position:fixed;left:12px;bottom:48px;z-index:2147483000;pointer-events:none;font:12px/1.3 ui-monospace,SFMono-Regular,Menlo,monospace;color:var(--c-text);background:var(--c-background);border:1px solid var(--c-second);border-radius:999px;padding:4px 10px;box-shadow:0 2px 8px rgba(0,0,0,.15);}</style><script>(()=>{const badge=document.createElement("div");badge.id="__dev-block-badge";badge.hidden=true;document.body.appendChild(badge);document.addEventListener("pointermove",(e)=>{const block=e.target instanceof Element?e.target.closest("article [data-block-id]"):null;if(!block){badge.hidden=true;return;}const kind=block.getAttribute("data-block-kind")||"block";const idx=block.getAttribute("data-block-index")||"";const id=block.getAttribute("data-block-id")||"";const heading=block.getAttribute("data-block-heading");badge.textContent=kind+" #"+idx+" · "+id+(heading?" · #"+heading:"");badge.hidden=false;});document.addEventListener("pointerleave",()=>{badge.hidden=true;});})();</script>`

func injectDevScripts(data []byte, version int, agentation, blockInspector, authSwitcher bool) []byte {
	script := fmt.Sprintf(`<script>setInterval(async()=>{try{if(await(await fetch('/__reload',{cache:'no-store'})).text()!==%q)location.reload()}catch(e){}},500)</script>`, fmt.Sprint(version))
	if authSwitcher {
		script += devAuthSwitcherSnippet
	}
	if blockInspector {
		script += blockInspectorSnippet
	}
	if agentation {
		script += agentationScript
	}
	return bytes.Replace(data, []byte("</body>"), []byte(script+"</body>"), 1)
}

func serve(root, addr string) error {
	files, err := build(root)
	if err != nil {
		return err
	}
	stamp, err := fingerprint(root)
	if err != nil {
		return err
	}
	var mu sync.RWMutex
	version := 1
	go func() {
		for range time.Tick(400 * time.Millisecond) {
			next, err := fingerprint(root)
			if err != nil {
				log.Print(err)
				continue
			}
			if next == stamp {
				continue
			}
			stamp = next
			updated, err := build(root)
			if err != nil {
				log.Printf("build failed: %v", err)
				continue
			}
			mu.Lock()
			files = updated
			version++
			mu.Unlock()
			log.Print("site rebuilt")
		}
	}()
	mux := http.NewServeMux()
	mux.Handle("/api/", newDevAPI(os.Getenv("BLOG_DEV_SEED") != "0"))
	mux.HandleFunc("/", func(w http.ResponseWriter, r *http.Request) {
		mu.RLock()
		currentFiles, currentVersion := files, version
		mu.RUnlock()
		w.Header().Set("Cache-Control", "no-store")
		if r.URL.Path == "/__reload" {
			fmt.Fprint(w, currentVersion)
			return
		}
		url := path.Clean(r.URL.Path)
		if strings.HasSuffix(r.URL.Path, "/") && url != "/" {
			url += "/"
		}
		data, ok := currentFiles[url]
		if !ok && strings.HasSuffix(url, "/index.html") {
			url = strings.TrimSuffix(url, "index.html")
			data, ok = currentFiles[url]
		}
		if !ok && !strings.HasSuffix(url, "/") {
			if _, ok := currentFiles[url+"/"]; ok {
				redirectDirectory(w, r, url)
				return
			}
		}
		if !ok {
			http.NotFound(w, r)
			return
		}
		if strings.HasSuffix(url, "/") || strings.HasSuffix(url, ".html") {
			w.Header().Set("Content-Type", "text/html; charset=utf-8")
			data = injectDevScripts(data, currentVersion, os.Getenv("BLOG_DEV_AGENTATION") != "0", os.Getenv("BLOG_DEV_BLOCKS") == "1", os.Getenv("BLOG_DEV_SWITCHER") != "0")
		} else if path.Ext(url) == ".m4a" {
			w.Header().Set("Content-Type", "audio/mp4")
		} else if typ := mime.TypeByExtension(path.Ext(url)); typ != "" {
			w.Header().Set("Content-Type", typ)
		}
		http.ServeContent(w, r, path.Base(url), time.Time{}, bytes.NewReader(data))
	})
	log.Printf("serving http://%s", addr)
	return http.ListenAndServe(addr, mux)
}

// loadDevEnv loads optional local settings without overriding the shell environment.
func loadDevEnv(root string) error {
	err := godotenv.Load(filepath.Join(root, ".env.local"))
	if os.IsNotExist(err) {
		return nil
	}
	return err
}
