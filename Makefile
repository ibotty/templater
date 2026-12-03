TEMPLATER ?= cargo run --
VERAPDF ?= verapdf

PDFA_LEVELS = 3a 3u 3b

.PHONY: test-pdfa
test-pdfa:
	mkdir -p target/pdfa
	@for l in $(PDFA_LEVELS); do \
	  $(TEMPLATER) -t templates/pdfa-sample.mkiv -i examples/pdfa-sample.json \
	    --pdfa $$l -o target/pdfa/$$l.pdf || exit 1; \
	  $(VERAPDF) --flavour $$l target/pdfa/$$l.pdf || exit 1; \
	done
