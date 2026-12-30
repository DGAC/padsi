all: build-linux build-windows

build-linux:
	cargo build --release

build-windows:
	cargo build --target x86_64-pc-windows-gnu --release

audit:
	cargo audit

clean:
	cargo clean
