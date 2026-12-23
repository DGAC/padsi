all: build

build:
	cargo build --release
	strip target/release/fuse-proxy
	strip target/release/fuse-shim

clean:
	cargo clean
