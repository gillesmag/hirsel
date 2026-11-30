# HTTP diagnostics

The HTTP supervisor starts one diagnostic worker with its granted `Stderr`.
After finishing the transport, a connection or promoted owner sends its failure to this worker.
It looks up the registered method and route pattern and writes the ordered cause kinds and sites.
Admission failures carry the refused limit and counts. [HTTP errors](../../../docs/spec/http.md#http-12-errors-are-values)
