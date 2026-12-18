package analysis

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/jcucci/diffvet-go/internal/protocol"
)

func strPtr(s string) *string { return &s }

func writeFixtureFiles(t *testing.T, root string, files map[string]string) {
	t.Helper()
	for rel, content := range files {
		full := filepath.Join(root, filepath.FromSlash(rel))
		if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
			t.Fatalf("mkdir %s: %v", full, err)
		}
		if err := os.WriteFile(full, []byte(content), 0o644); err != nil {
			t.Fatalf("write %s: %v", full, err)
		}
	}
}

func createMultiPackageFixture(t *testing.T) string {
	t.Helper()
	root := t.TempDir()
	writeFixtureFiles(t, root, map[string]string{
		"go.mod": "module example.com/shop\n\ngo 1.24\n",
		"pkg/orders/orders.go": `package orders

import "errors"

// Order represents a customer order.
type Order struct {
	ID         string
	CustomerID string
	Amount     int64
}

// Invoice is an unrelated struct with a same-named CustomerID field.
type Invoice struct {
	CustomerID string
}

// Store persists orders.
type Store interface {
	Get(id string) (Order, error)
	Save(o Order) error
}

// MemoryStore implements Store.
type MemoryStore struct {
	items map[string]Order
}

func (m *MemoryStore) Get(id string) (Order, error) {
	o, ok := m.items[id]
	if !ok {
		return Order{}, errors.New("not found")
	}
	return o, nil
}

func (m *MemoryStore) Save(o Order) error {
	if m.items == nil {
		m.items = make(map[string]Order)
	}
	m.items[o.ID] = o
	return nil
}

// CreateOrder creates an order for a customer.
func CreateOrder(customerID string, amount int64) (Order, error) {
	if customerID == "" {
		return Order{}, errors.New("empty customer")
	}
	return Order{ID: "ord-1", CustomerID: customerID, Amount: amount}, nil
}

// Summary formats a brief summary using a value receiver.
func (o Order) Summary() string {
	return o.ID + ":" + o.CustomerID
}

// LegacyHelper is an exported function that may be removed.
func LegacyHelper() string {
	return "legacy"
}
`,
		"pkg/billing/billing.go": `package billing

import "example.com/shop/pkg/orders"

func Charge(store orders.Store, customerID string, amount int64) (string, error) {
	ord, err := orders.CreateOrder(customerID, amount)
	if err != nil {
		return "", err
	}
	if err := store.Save(ord); err != nil {
		return "", err
	}
	inv := orders.Invoice{CustomerID: customerID}
	_ = inv.CustomerID
	return ord.CustomerID + ":" + ord.Summary() + ":" + orders.LegacyHelper(), nil
}
`,
		"cmd/server/main.go": `package main

import (
	"fmt"

	"example.com/shop/pkg/billing"
	"example.com/shop/pkg/orders"
)

func main() {
	store := &orders.MemoryStore{}
	ord, err := orders.CreateOrder("cust-1", 500)
	if err != nil {
		fmt.Println(err)
		return
	}
	out, err := billing.Charge(store, ord.CustomerID, ord.Amount)
	if err != nil {
		fmt.Println(err)
		return
	}
	fmt.Println(out)
}
`,
	})
	return root
}

func TestBreakingAPIChangesAndCrossPackageCallerImpact(t *testing.T) {
	root := createMultiPackageFixture(t)

	beforeBytes, err := os.ReadFile(filepath.Join(root, "pkg/orders/orders.go"))
	if err != nil {
		t.Fatalf("read before: %v", err)
	}
	beforeContent := string(beforeBytes)

	// Apply breaking changes purely in memory (without mutating disk!):
	// 1. Order.CustomerID changed from string to int64 (must NOT count Invoice.CustomerID!)
	// 2. Store interface adds required Delete(id string) error method
	// 3. MemoryStore loses Save(o Order) error (interface satisfaction drift + removed method!)
	// 4. CreateOrder signature changes customerID string -> int
	// 5. Order.Summary receiver narrows from value Order to pointer *Order
	// 6. LegacyHelper removed
	afterContent := `package orders

import "errors"

// Order represents a customer order.
type Order struct {
	ID         string
	CustomerID int64
	Amount     int64
}

// Invoice is an unrelated struct with a same-named CustomerID field.
type Invoice struct {
	CustomerID string
}

// Store persists orders.
type Store interface {
	Get(id string) (Order, error)
	Save(o Order) error
	Delete(id string) error
}

// MemoryStore implements Store.
type MemoryStore struct {
	items map[string]Order
}

func (m *MemoryStore) Get(id string) (Order, error) {
	o, ok := m.items[id]
	if !ok {
		return Order{}, errors.New("not found")
	}
	return o, nil
}

// CreateOrder creates an order for a customer.
func CreateOrder(customerID int, amount int64) (Order, error) {
	if customerID == 0 {
		return Order{}, errors.New("empty customer")
	}
	return Order{ID: "ord-1", CustomerID: int64(customerID), Amount: amount}, nil
}

// Summary formats a brief summary using a pointer receiver.
func (o *Order) Summary() string {
	return o.ID
}
`

	req := protocol.AnalyzeRequest{
		ProtocolVersion: 1,
		Analyzer:        "go",
		RepoRoot:        root,
		SourceLabel:     "staged",
		Options:         map[string]any{"hunk_scoped": true, "caller_impact": true},
		Files: []protocol.AnalyzeFileRequest{
			{
				Path:   "pkg/orders/orders.go",
				Status: protocol.StatusModified,
				Hunks: []protocol.AnalyzeHunkRequest{
					{
						HunkID:       "hunk-api-1",
						OldStart:     5,
						OldCount:     55,
						NewStart:     5,
						NewCount:     45,
						AddedLines:   []uint32{8, 21, 38, 46},
						RemovedLines: []uint32{8, 36, 44, 52, 57},
					},
				},
				BeforeContent: strPtr(beforeContent),
				AfterContent:  strPtr(afterContent),
			},
		},
	}

	res := Analyze(req)

	// Verify disk was NOT touched by overlay analysis.
	diskAfter, err := os.ReadFile(filepath.Join(root, "pkg/orders/orders.go"))
	if err != nil {
		t.Fatalf("read disk after: %v", err)
	}
	if string(diskAfter) != beforeContent {
		t.Fatalf("disk file was mutated; overlay must remain strictly in memory")
	}

	// Index API breaking findings and metadata by symbol.
	apiFindings := make(map[string]protocol.SidecarFinding)
	apiMeta := make(map[string]protocol.SidecarMetadata)
	for _, f := range res.Findings {
		if f.RuleID == "go.api-breaking-change" {
			apiFindings[f.Symbol] = f
			if f.Category != protocol.CategoryContract {
				t.Errorf("expected category=contract for %s, got %q", f.Symbol, f.Category)
			}
			if f.Severity != protocol.SeverityError {
				t.Errorf("expected severity=error for %s, got %q", f.Symbol, f.Severity)
			}
		}
	}
	for _, m := range res.Metadata {
		if m.Kind == "public_api_impact" {
			apiMeta[m.Symbol] = m
			if !m.Breaking {
				t.Errorf("expected breaking=true on metadata for %s", m.Symbol)
			}
		}
	}

	// 1. CreateOrder signature break + cross-package callers in billing and cmd/server.
	createSym := "example.com/shop/pkg/orders.CreateOrder"
	if _, ok := apiFindings[createSym]; !ok {
		t.Fatalf("missing api-breaking-change for %s; got findings: %+v", createSym, apiFindings)
	}
	createMeta, ok := apiMeta[createSym]
	if !ok {
		t.Fatalf("missing public_api_impact metadata for %s", createSym)
	}
	if createMeta.CallerCount == nil || *createMeta.CallerCount != 2 {
		t.Fatalf("CreateOrder caller_count = %v (callers=%v), want 2", createMeta.CallerCount, createMeta.Callers)
	}
	assertContainsCallerPrefix(t, createMeta.Callers, "pkg/billing/billing.go:L")
	assertContainsCallerPrefix(t, createMeta.Callers, "cmd/server/main.go:L")

	// 2. Order.CustomerID field type change: must find Order.CustomerID callers (billing + server)
	// and NOT count Invoice.CustomerID in billing.go!
	fieldSym := "example.com/shop/pkg/orders.Order.CustomerID"
	if _, ok := apiFindings[fieldSym]; !ok {
		t.Fatalf("missing api-breaking-change for %s", fieldSym)
	}
	fieldMeta := apiMeta[fieldSym]
	if fieldMeta.CallerCount == nil || *fieldMeta.CallerCount < 2 {
		t.Fatalf("Order.CustomerID caller_count = %v (callers=%v), want >= 2", fieldMeta.CallerCount, fieldMeta.Callers)
	}
	// Verify billing.go's Invoice.CustomerID lines (13, 14) were NOT mistakenly counted!
	for _, c := range fieldMeta.Callers {
		if c == "pkg/billing/billing.go:L13" || c == "pkg/billing/billing.go:L14" {
			t.Errorf("Order.CustomerID falsely counted unrelated Invoice.CustomerID reference %s", c)
		}
	}

	// 3. Store interface added required method `Delete`.
	ifaceSym := "example.com/shop/pkg/orders.Store.Delete"
	if _, ok := apiFindings[ifaceSym]; !ok {
		t.Fatalf("missing api-breaking-change for added interface method %s", ifaceSym)
	}
	if m, ok := apiMeta[ifaceSym]; !ok || m.CallerCount == nil || *m.CallerCount < 1 {
		t.Fatalf("expected callers referencing Store interface for %s, got %+v", ifaceSym, m)
	}

	// 4. MemoryStore interface drift (no longer implements Store) + removed Save method.
	if _, ok := apiFindings["example.com/shop/pkg/orders.MemoryStore.Save"]; !ok {
		t.Errorf("missing api-breaking-change for removed method MemoryStore.Save")
	}
	if _, ok := apiFindings["example.com/shop/pkg/orders.MemoryStore"]; !ok {
		t.Errorf("missing interface_drift api-breaking-change for MemoryStore")
	}

	// 5. Order.Summary value -> pointer receiver narrowing.
	if _, ok := apiFindings["example.com/shop/pkg/orders.Order.Summary"]; !ok {
		t.Errorf("missing api-breaking-change for Order.Summary receiver narrowing")
	}

	// 6. LegacyHelper removed + caller in billing.go.
	legacySym := "example.com/shop/pkg/orders.LegacyHelper"
	if _, ok := apiFindings[legacySym]; !ok {
		t.Errorf("missing api-breaking-change for removed function %s", legacySym)
	}
	if m := apiMeta[legacySym]; m.CallerCount == nil || *m.CallerCount != 1 {
		t.Errorf("LegacyHelper caller_count = %v (callers=%v), want 1", m.CallerCount, m.Callers)
	}
}

func TestNonBreakingAPIChangesStayQuiet(t *testing.T) {
	root := createMultiPackageFixture(t)
	beforeBytes, err := os.ReadFile(filepath.Join(root, "pkg/orders/orders.go"))
	if err != nil {
		t.Fatalf("read before: %v", err)
	}
	beforeContent := string(beforeBytes)

	// Non-breaking changes:
	// - Parameter rename: customerID -> custID (same type string)
	// - Formatting & comment edits
	// - Body-only change
	// - Adding a brand-new exported function `FormatOrder`
	// - Adding a brand-new exported struct field `Notes string`
	// - Adding a brand-new unexported helper (used so unused-symbol doesn't fire)
	afterContent := `package orders

import "errors"

// Order represents a customer order (updated doc comment).
type Order struct {
	ID         string
	CustomerID string
	Amount     int64
	Notes      string
}

// Invoice is an unrelated struct with a same-named CustomerID field.
type Invoice struct {
	CustomerID string
}

// Store persists orders.
type Store interface {
	Get(id string) (Order, error)
	Save(o Order) error
}

// MemoryStore implements Store.
type MemoryStore struct {
	items map[string]Order
}

func (m *MemoryStore) Get(id string) (Order, error) {
	o, ok := m.items[id]
	if !ok {
		return Order{}, errors.New("not found")
	}
	return o, nil
}

func (m *MemoryStore) Save(o Order) error {
	if m.items == nil {
		m.items = make(map[string]Order)
	}
	m.items[o.ID] = o
	return nil
}

// CreateOrder creates an order for a customer (renamed parameter only).
func CreateOrder(
	custID string,
	totalCents int64,
) (Order, error) {
	if custID == "" {
		return Order{}, errors.New("empty customer")
	}
	return Order{ID: defaultID(), CustomerID: custID, Amount: totalCents}, nil
}

func defaultID() string { return "ord-2" }

// Summary formats a brief summary using a value receiver.
func (o Order) Summary() string {
	return o.ID + ":" + o.CustomerID
}

// LegacyHelper is an exported function.
func LegacyHelper() string {
	return "legacy-v2"
}

// FormatOrder is a newly added backwards-compatible exported function.
func FormatOrder(o Order) string {
	return o.Summary()
}
`

	req := protocol.AnalyzeRequest{
		ProtocolVersion: 1,
		Analyzer:        "go",
		RepoRoot:        root,
		Files: []protocol.AnalyzeFileRequest{
			{
				Path:   "pkg/orders/orders.go",
				Status: protocol.StatusModified,
				Hunks: []protocol.AnalyzeHunkRequest{
					{
						HunkID:     "h-nonbreaking",
						OldStart:   1,
						OldCount:   60,
						NewStart:   1,
						NewCount:   72,
						AddedLines: []uint32{5, 10, 45, 46, 47, 48, 53, 56, 65, 69, 70, 71},
					},
				},
				BeforeContent: strPtr(beforeContent),
				AfterContent:  strPtr(afterContent),
			},
		},
	}

	res := Analyze(req)
	for _, f := range res.Findings {
		t.Errorf("unexpected finding on non-breaking edit: %+v", f)
	}
	if len(res.Metadata) != 0 {
		t.Errorf("unexpected metadata on non-breaking edit: %+v", res.Metadata)
	}
}

func TestSemanticErrorHandlingSmells(t *testing.T) {
	root := t.TempDir()
	beforeSrc := `package errdemo

import (
	"errors"
	"fmt"
	"log"
	"strings"
)

type customErr struct{ msg string }

func (c customErr) Error() string { return c.msg }

var ErrDomain = errors.New("domain error")

func doWork() error { return nil }
func doPair() (string, error) { return "ok", nil }
func doCustom() customErr { return customErr{"boom"} }
func doInt() int { return 42 }

// Pre-existing untouched unchecked error on line 22 (outside changed hunk).
func preExisting() {
	doWork()
}
`
	afterSrc := beforeSrc + `
func badErrorHandling(items []string) error {
	doWork()
	_ = doWork()
	val, _ := doPair()
	_ = val
	doCustom()

	if err := doWork(); err != nil {
	}

	if err := doWork(); err != nil {
		_ = err
	}

	if err := doWork(); err != nil {
		return nil
	}

	for range items {
		if err := doWork(); err != nil {
			continue
		}
	}
	return nil
}

func goodErrorHandling() error {
	fmt.Println("benign stdout")
	var sb strings.Builder
	sb.WriteString("benign builder")
	_ = doInt()

	if err := doWork(); err != nil {
		return err
	}
	if err := doWork(); err != nil {
		return fmt.Errorf("wrap: %w", err)
	}
	if err := doWork(); err != nil {
		return ErrDomain
	}
	if err := doWork(); err != nil {
		log.Printf("warn: %v", err)
		return nil
	}
	return nil
}
`
	writeFixtureFiles(t, root, map[string]string{
		"go.mod":             "module example.com/errdemo\n\ngo 1.24\n",
		"errdemo/errdemo.go": beforeSrc,
	})

	var added []uint32
	for ln := uint32(25); ln <= 76; ln++ {
		added = append(added, ln)
	}

	req := protocol.AnalyzeRequest{
		ProtocolVersion: 1,
		Analyzer:        "go",
		RepoRoot:        root,
		Files: []protocol.AnalyzeFileRequest{
			{
				Path:   "errdemo/errdemo.go",
				Status: protocol.StatusModified,
				Hunks: []protocol.AnalyzeHunkRequest{
					{
						HunkID:     "h-err",
						OldStart:   25,
						OldCount:   0,
						NewStart:   25,
						NewCount:   52,
						AddedLines: added,
					},
				},
				BeforeContent: strPtr(beforeSrc),
				AfterContent:  strPtr(afterSrc),
			},
		},
	}

	res := Analyze(req)

	var unchecked, swallowed []protocol.SidecarFinding
	for _, f := range res.Findings {
		switch f.RuleID {
		case "go.unchecked-error":
			unchecked = append(unchecked, f)
		case "go.swallowed-error":
			swallowed = append(swallowed, f)
		}
	}

	// Expect exactly 4 unchecked-error findings (doWork(), _ = doWork(), val, _ := doPair(), doCustom()),
	// NOT preExisting() on line 23, and NOT fmt.Println / strings.Builder.WriteString / doInt().
	if len(unchecked) != 4 {
		t.Fatalf("got %d unchecked-error findings, want 4:\n%+v", len(unchecked), unchecked)
	}
	for _, f := range unchecked {
		if f.LineStart < 25 || f.LineStart > 50 {
			t.Errorf("unchecked-error fired outside badErrorHandling (line %d): %s", f.LineStart, f.Title)
		}
	}

	// Expect exactly 4 swallowed-error findings (empty if, _ = err, return nil, continue),
	// and ZERO in goodErrorHandling().
	if len(swallowed) != 4 {
		t.Fatalf("got %d swallowed-error findings, want 4:\n%+v", len(swallowed), swallowed)
	}
	for _, f := range swallowed {
		if f.LineStart < 25 || f.LineStart > 50 {
			t.Errorf("swallowed-error fired outside badErrorHandling (line %d): %s", f.LineStart, f.Title)
		}
	}
}

func TestHunkScopedVetAnalyzersAndTypecheck(t *testing.T) {
	t.Run("copylocks lostcancel nilness printf scoped to hunks", func(t *testing.T) {
		root := t.TempDir()
		beforeSrc := `package vetdemo

import (
	"context"
	"fmt"
	"sync"
)

// Pre-existing untouched printf bug on line 11 (MUST NOT be reported!).
func preExistingPrintf() {
	fmt.Printf("%d", "pre-existing")
}

func keep() {
	_ = context.Background()
	var mu sync.Mutex
	mu.Lock()
	mu.Unlock()
}
`
		afterSrc := beforeSrc + `
func copyMutex(mu sync.Mutex) {
	mu.Lock()
	mu.Unlock()
}

func leakCancel(parent context.Context) context.Context {
	ctx, _ := context.WithCancel(parent)
	return ctx
}

func derefNil() int {
	var p *int
	return *p
}

func badPrintf() {
	fmt.Printf("%d", "wrong-type")
}
`
		writeFixtureFiles(t, root, map[string]string{
			"go.mod":             "module example.com/vetdemo\n\ngo 1.24\n",
			"vetdemo/vetdemo.go": beforeSrc,
		})

		var added []uint32
		for ln := uint32(20); ln <= 39; ln++ {
			added = append(added, ln)
		}

		req := protocol.AnalyzeRequest{
			ProtocolVersion: 1,
			Analyzer:        "go",
			RepoRoot:        root,
			Files: []protocol.AnalyzeFileRequest{
				{
					Path:   "vetdemo/vetdemo.go",
					Status: protocol.StatusModified,
					Hunks: []protocol.AnalyzeHunkRequest{
						{
							HunkID:     "h-vet",
							OldStart:   20,
							OldCount:   0,
							NewStart:   20,
							NewCount:   20,
							AddedLines: added,
						},
					},
					BeforeContent: strPtr(beforeSrc),
					AfterContent:  strPtr(afterSrc),
				},
			},
		}

		res := Analyze(req)
		byRule := make(map[string][]protocol.SidecarFinding)
		for _, f := range res.Findings {
			byRule[f.RuleID] = append(byRule[f.RuleID], f)
		}

		for _, wantRule := range []string{"go.copylocks", "go.lostcancel", "go.nilness", "go.printf"} {
			if len(byRule[wantRule]) == 0 {
				t.Errorf("expected finding for %s; all findings: %+v", wantRule, res.Findings)
			}
		}

		// Verify pre-existing printf on line 11 was NOT reported!
		for _, f := range byRule["go.printf"] {
			if f.LineStart == 11 {
				t.Errorf("pre-existing untouched printf finding on line 11 should have been suppressed")
			}
		}
	})

	t.Run("loopclosure on go 1.21 module", func(t *testing.T) {
		root := t.TempDir()
		src := `package legacy

import "fmt"

func spawnAll(items []string) {
	for _, v := range items {
		go func() {
			fmt.Println(v)
		}()
	}
}
`
		writeFixtureFiles(t, root, map[string]string{
			"go.mod":           "module example.com/legacy\n\ngo 1.21\n",
			"legacy/legacy.go": src,
		})

		req := protocol.AnalyzeRequest{
			ProtocolVersion: 1,
			Analyzer:        "go",
			RepoRoot:        root,
			Files: []protocol.AnalyzeFileRequest{
				{
					Path:   "legacy/legacy.go",
					Status: protocol.StatusAdded,
					Hunks: []protocol.AnalyzeHunkRequest{
						{
							HunkID:     "h-loop",
							NewStart:   1,
							NewCount:   12,
							AddedLines: []uint32{5, 6, 7, 8, 9, 10},
						},
					},
					AfterContent: strPtr(src),
				},
			},
		}

		res := Analyze(req)
		found := false
		for _, f := range res.Findings {
			if f.RuleID == "go.loopclosure" {
				found = true
			}
		}
		if !found {
			t.Fatalf("expected go.loopclosure finding on go 1.21 module; got: %+v", res.Findings)
		}
	})

	t.Run("hunk-scoped compiler typecheck error", func(t *testing.T) {
		root := t.TempDir()
		beforeSrc := `package badtype

func existing() int { return 1 }
`
		afterSrc := `package badtype

func existing() int { return 1 }

func broken() int {
	var x int = "not-an-int"
	return x
}
`
		writeFixtureFiles(t, root, map[string]string{
			"go.mod":             "module example.com/badtype\n\ngo 1.24\n",
			"badtype/badtype.go": beforeSrc,
		})

		req := protocol.AnalyzeRequest{
			ProtocolVersion: 1,
			Analyzer:        "go",
			RepoRoot:        root,
			Files: []protocol.AnalyzeFileRequest{
				{
					Path:   "badtype/badtype.go",
					Status: protocol.StatusModified,
					Hunks: []protocol.AnalyzeHunkRequest{
						{
							HunkID:     "h-tc",
							OldStart:   4,
							OldCount:   0,
							NewStart:   4,
							NewCount:   5,
							AddedLines: []uint32{5, 6, 7, 8},
						},
					},
					BeforeContent: strPtr(beforeSrc),
					AfterContent:  strPtr(afterSrc),
				},
			},
		}

		res := Analyze(req)
		found := false
		for _, f := range res.Findings {
			if f.RuleID == "go.typecheck" && f.Severity == protocol.SeverityError && f.LineStart == 6 {
				found = true
			}
		}
		if !found {
			t.Fatalf("expected go.typecheck error on line 6; got: %+v", res.Findings)
		}
	})
}

func TestUnusedUnexportedSymbols(t *testing.T) {
	root := t.TempDir()
	beforeSrc := `package unuseddemo

// Pre-existing unused function on line 4 (outside changed hunk; must NOT fire).
func preExistingUnused() {}

type Worker struct {
	name string
}

func NewWorker(name string) *Worker {
	return &Worker{name: name}
}
`
	afterSrc := `package unuseddemo

// Pre-existing unused function on line 4 (outside changed hunk; must NOT fire).
func preExistingUnused() {}

type Worker struct {
	name      string
	staleFlag bool
	usedFlag  bool
}

var staleRegistry = map[string]int{}
var usedRegistry = map[string]int{}

func init() {}

func staleHelper() int { return 1 }

func usedInTestHelper() int { return 2 }

func NewWorker(name string) *Worker {
	usedRegistry[name] = 1
	return &Worker{name: name, usedFlag: true}
}

func (w *Worker) IsUsed() bool { return w.usedFlag }
`
	testSrc := `package unuseddemo

import "testing"

func TestInternalHelper(t *testing.T) {
	if usedInTestHelper() != 2 {
		t.Fatal("unexpected")
	}
}
`
	writeFixtureFiles(t, root, map[string]string{
		"go.mod":                    "module example.com/unuseddemo\n\ngo 1.24\n",
		"unuseddemo/worker.go":      beforeSrc,
		"unuseddemo/worker_test.go": testSrc,
	})

	req := protocol.AnalyzeRequest{
		ProtocolVersion: 1,
		Analyzer:        "go",
		RepoRoot:        root,
		Files: []protocol.AnalyzeFileRequest{
			{
				Path:   "unuseddemo/worker.go",
				Status: protocol.StatusModified,
				Hunks: []protocol.AnalyzeHunkRequest{
					{
						HunkID:     "h-unused",
						OldStart:   6,
						OldCount:   7,
						NewStart:   6,
						NewCount:   21,
						AddedLines: []uint32{8, 9, 12, 13, 15, 17, 19, 22, 23, 26},
					},
				},
				BeforeContent: strPtr(beforeSrc),
				AfterContent:  strPtr(afterSrc),
			},
		},
	}

	res := Analyze(req)
	unusedSyms := make(map[string]protocol.SidecarFinding)
	for _, f := range res.Findings {
		if f.RuleID == "go.unused-symbol" {
			unusedSyms[f.Symbol] = f
		}
	}

	expected := []string{
		"example.com/unuseddemo/unuseddemo.Worker.staleFlag",
		"example.com/unuseddemo/unuseddemo.staleRegistry",
		"example.com/unuseddemo/unuseddemo.staleHelper",
	}
	for _, sym := range expected {
		if _, ok := unusedSyms[sym]; !ok {
			t.Errorf("missing expected unused-symbol finding for %s; got %+v", sym, unusedSyms)
		}
	}

	unexpected := []string{
		"example.com/unuseddemo/unuseddemo.preExistingUnused",
		"example.com/unuseddemo/unuseddemo.usedInTestHelper",
		"example.com/unuseddemo/unuseddemo.usedRegistry",
		"example.com/unuseddemo/unuseddemo.Worker.usedFlag",
		"example.com/unuseddemo/unuseddemo.init",
	}
	for _, sym := range unexpected {
		if f, ok := unusedSyms[sym]; ok {
			t.Errorf("unexpected unused-symbol finding for %s: %+v", sym, f)
		}
	}
}

func TestGracefulDegradationWithoutGoMod(t *testing.T) {
	root := t.TempDir()
	src := `package standalone

func Helper() int { return 1 }
`
	writeFixtureFiles(t, root, map[string]string{
		"standalone.go": src,
	})

	req := protocol.AnalyzeRequest{
		ProtocolVersion: 1,
		Analyzer:        "go",
		RepoRoot:        root,
		Files: []protocol.AnalyzeFileRequest{
			{
				Path:   "standalone.go",
				Status: protocol.StatusAdded,
				Hunks: []protocol.AnalyzeHunkRequest{
					{HunkID: "h1", NewStart: 1, NewCount: 3, AddedLines: []uint32{1, 2, 3}},
				},
				AfterContent: strPtr(src),
			},
		},
	}

	res := Analyze(req)
	hasNoGoModDiag := false
	for _, d := range res.Diagnostics {
		if d.Level == protocol.DiagnosticWarn && strings.Contains(d.Message, "No go.mod found") {
			hasNoGoModDiag = true
		}
	}
	if !hasNoGoModDiag {
		t.Fatalf("expected non-fatal diagnostic warning about missing go.mod; got diagnostics: %+v", res.Diagnostics)
	}
}

func TestGracefulDegradationOnBrokenGoMod(t *testing.T) {
	root := t.TempDir()
	src := `package broken

func Hello() string { return "hi" }
`
	writeFixtureFiles(t, root, map[string]string{
		"go.mod":    "this is not valid go.mod syntax !!!\n",
		"broken.go": src,
	})

	req := protocol.AnalyzeRequest{
		ProtocolVersion: 1,
		Analyzer:        "go",
		RepoRoot:        root,
		Files: []protocol.AnalyzeFileRequest{
			{
				Path:   "broken.go",
				Status: protocol.StatusAdded,
				Hunks: []protocol.AnalyzeHunkRequest{
					{HunkID: "h1", NewStart: 1, NewCount: 3, AddedLines: []uint32{1, 2, 3}},
				},
				AfterContent: strPtr(src),
			},
		},
	}

	res := Analyze(req)
	if len(res.Diagnostics) == 0 {
		t.Fatalf("expected non-fatal diagnostic notice when go.mod is invalid")
	}
}

func TestDeletedFileExportedAPIRemoval(t *testing.T) {
	root := createMultiPackageFixture(t)
	legacySrc := `package orders

func ExtraLegacy() string { return "extra" }
`
	callerSrc := `package billing

import "example.com/shop/pkg/orders"

func UseExtra() string {
	return orders.ExtraLegacy()
}
`
	writeFixtureFiles(t, root, map[string]string{
		"pkg/orders/extra.go":  legacySrc,
		"pkg/billing/extra.go": callerSrc,
	})

	req := protocol.AnalyzeRequest{
		ProtocolVersion: 1,
		Analyzer:        "go",
		RepoRoot:        root,
		SourceLabel:     "staged",
		Files: []protocol.AnalyzeFileRequest{
			{
				Path:   "pkg/orders/extra.go",
				Status: protocol.StatusDeleted,
				Hunks: []protocol.AnalyzeHunkRequest{
					{
						HunkID:       "h-del",
						OldStart:     1,
						OldCount:     3,
						NewStart:     0,
						NewCount:     0,
						RemovedLines: []uint32{1, 2, 3},
					},
				},
				BeforeContent: strPtr(legacySrc),
			},
		},
	}

	res := Analyze(req)
	found := false
	for _, f := range res.Findings {
		if f.RuleID == "go.api-breaking-change" && f.Symbol == "example.com/shop/pkg/orders.ExtraLegacy" {
			found = true
		}
	}
	if !found {
		t.Fatalf("expected api-breaking-change for deleted file symbol ExtraLegacy; got %+v", res.Findings)
	}
	foundMeta := false
	for _, m := range res.Metadata {
		if m.Kind == "public_api_impact" && m.Symbol == "example.com/shop/pkg/orders.ExtraLegacy" {
			if m.CallerCount == nil || *m.CallerCount != 1 {
				t.Fatalf("expected caller_count=1 for deleted symbol ExtraLegacy, got %v (callers=%v)", m.CallerCount, m.Callers)
			}
			assertContainsCallerPrefix(t, m.Callers, "pkg/billing/extra.go:L")
			foundMeta = true
		}
	}
	if !foundMeta {
		t.Fatalf("missing public_api_impact metadata for deleted file symbol ExtraLegacy")
	}
}

func TestRegressionAliasEmbeddedInterfacePromotedFieldAndMultilineAssign(t *testing.T) {
	t.Run("exported type alias break and embedded interface line anchoring", func(t *testing.T) {
		root := t.TempDir()
		beforeSrc := `package contracts

import "io"

type AccountID = string

type Stream interface {
	io.Reader
}

type Record struct {
	Code string
}

func (r Record) Clone() Record { return r }
`
		afterSrc := `package contracts

import "io"

type AccountID = int64

type Stream interface {
	io.Reader
	io.Closer
}

// shifted declaration lines to verify moved self-reference is not counted as caller.
type Record struct {
	Code int
}

func (r Record) Clone() Record { return r }
`
		callerSrc := `package consumer

import "example.com/reg/contracts"

func Use(id contracts.AccountID, s contracts.Stream) contracts.Record {
	_ = id
	_ = s
	return contracts.Record{Code: "x"}
}
`
		writeFixtureFiles(t, root, map[string]string{
			"go.mod":                 "module example.com/reg\n\ngo 1.24\n",
			"contracts/contracts.go": beforeSrc,
			"consumer/consumer.go":   callerSrc,
		})

		req := protocol.AnalyzeRequest{
			ProtocolVersion: 1,
			Analyzer:        "go",
			RepoRoot:        root,
			Files: []protocol.AnalyzeFileRequest{
				{
					Path:   "contracts/contracts.go",
					Status: protocol.StatusModified,
					Hunks: []protocol.AnalyzeHunkRequest{
						{
							HunkID:       "h-reg",
							OldStart:     5,
							OldCount:     11,
							NewStart:     5,
							NewCount:     13,
							AddedLines:   []uint32{5, 9, 12, 14},
							RemovedLines: []uint32{5, 12},
						},
					},
					BeforeContent: strPtr(beforeSrc),
					AfterContent:  strPtr(afterSrc),
				},
			},
		}

		res := Analyze(req)
		findingsBySym := make(map[string]protocol.SidecarFinding)
		for _, f := range res.Findings {
			if f.RuleID == "go.api-breaking-change" {
				findingsBySym[f.Symbol] = f
			}
		}

		// 1. Exported type alias `AccountID = string` -> `AccountID = int64` MUST be flagged.
		if _, ok := findingsBySym["example.com/reg/contracts.AccountID"]; !ok {
			t.Fatalf("expected breaking change for exported type alias AccountID; got %+v", findingsBySym)
		}

		// 2. Embedded interface method `Stream.Close` MUST anchor to Stream's line (line 7), NOT GOROOT io.go line!
		closeFinding, ok := findingsBySym["example.com/reg/contracts.Stream.Close"]
		if !ok {
			t.Fatalf("expected breaking change for added embedded interface method Stream.Close; got %+v", findingsBySym)
		}
		if closeFinding.LineStart != 7 {
			t.Errorf("Stream.Close anchored to line %d, want 7 (Stream declaration line)", closeFinding.LineStart)
		}
	})

	t.Run("promoted embedded struct field used in internal test is not flagged unused", func(t *testing.T) {
		root := t.TempDir()
		beforeSrc := `package embeddemo

type base struct{}
type Outer struct{ base }
`
		afterSrc := `package embeddemo

type base struct {
	promotedFlag bool
}
type Outer struct{ base }
`
		testSrc := `package embeddemo

import "testing"

func TestPromoted(t *testing.T) {
	var o Outer
	if o.promotedFlag {
		t.Fatal("unexpected")
	}
}
`
		writeFixtureFiles(t, root, map[string]string{
			"go.mod":                  "module example.com/embeddemo\n\ngo 1.24\n",
			"embeddemo/embed.go":      beforeSrc,
			"embeddemo/embed_test.go": testSrc,
		})

		req := protocol.AnalyzeRequest{
			ProtocolVersion: 1,
			Analyzer:        "go",
			RepoRoot:        root,
			Files: []protocol.AnalyzeFileRequest{
				{
					Path:   "embeddemo/embed.go",
					Status: protocol.StatusModified,
					Hunks: []protocol.AnalyzeHunkRequest{
						{
							HunkID:     "h-embed",
							OldStart:   3,
							OldCount:   2,
							NewStart:   3,
							NewCount:   4,
							AddedLines: []uint32{3, 4, 5},
						},
					},
					BeforeContent: strPtr(beforeSrc),
					AfterContent:  strPtr(afterSrc),
				},
			},
		}

		res := Analyze(req)
		for _, f := range res.Findings {
			if f.RuleID == "go.unused-symbol" {
				t.Fatalf("unexpected false-positive unused-symbol on promoted field used in test: %+v", f)
			}
		}
	})

	t.Run("multiline blank error assignment where only LHS line is edited", func(t *testing.T) {
		root := t.TempDir()
		beforeSrc := `package mlerr

func produce() (string, error) { return "ok", nil }

func run() error {
	val, err :=
		produce()
	_ = val
	return err
}
`
		afterSrc := `package mlerr

func produce() (string, error) { return "ok", nil }

func run() error {
	val, _ :=
		produce()
	_ = val
	return nil
}
`
		writeFixtureFiles(t, root, map[string]string{
			"go.mod":         "module example.com/mlerr\n\ngo 1.24\n",
			"mlerr/mlerr.go": beforeSrc,
		})

		req := protocol.AnalyzeRequest{
			ProtocolVersion: 1,
			Analyzer:        "go",
			RepoRoot:        root,
			Files: []protocol.AnalyzeFileRequest{
				{
					Path:   "mlerr/mlerr.go",
					Status: protocol.StatusModified,
					Hunks: []protocol.AnalyzeHunkRequest{
						{
							HunkID:       "h-ml",
							OldStart:     6,
							OldCount:     4,
							NewStart:     6,
							NewCount:     4,
							AddedLines:   []uint32{6, 9}, // Notice line 7 (`produce()`) is untouched!
							RemovedLines: []uint32{6, 9},
						},
					},
					BeforeContent: strPtr(beforeSrc),
					AfterContent:  strPtr(afterSrc),
				},
			},
		}

		res := Analyze(req)
		found := false
		for _, f := range res.Findings {
			if f.RuleID == "go.unchecked-error" && f.LineStart == 6 && f.LineEnd == 7 {
				found = true
			}
		}
		if !found {
			t.Fatalf("expected go.unchecked-error on multiline blank assignment (lines 6..7); got %+v", res.Findings)
		}
	})
}

func assertContainsCallerPrefix(t *testing.T, callers []string, prefix string) {
	t.Helper()
	for _, c := range callers {
		if strings.HasPrefix(c, prefix) {
			return
		}
	}
	t.Errorf("expected caller with prefix %q in %v", prefix, callers)
}
