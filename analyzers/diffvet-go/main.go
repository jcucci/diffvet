// Command diffvet-go is the first-party Go Deep Analyzer sidecar for diffvet.
package main

import (
	"os"

	"github.com/jcucci/diffvet-go/internal/cli"
)

func main() {
	os.Exit(cli.Run(os.Args[1:], os.Stdin, os.Stdout, os.Stderr))
}
