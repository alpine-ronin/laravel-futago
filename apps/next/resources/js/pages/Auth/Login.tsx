import { Head, useForm } from '@inertiajs/react';
import type { FormEvent } from 'react';

export default function Login() {
    const form = useForm({ email: 'johndoe@example.com', password: 'secret', remember: false });

    function login(event: FormEvent) {
        event.preventDefault();
        form.post('/login');
    }

    return (
        <div className="flex min-h-screen items-center justify-center bg-indigo-800 p-6">
            <Head title="Login" />
            <div className="w-full max-w-md">
                <form className="mt-8 overflow-hidden rounded-lg bg-white shadow-xl" onSubmit={login}>
                    <div className="px-10 py-12">
                        <h1 className="text-center text-3xl font-bold">Welcome Back!</h1>
                        <div className="mx-auto mt-6 w-24 border-b-2" />
                        <label className="mt-10 block" htmlFor="email">
                            Email
                        </label>
                        <input
                            id="email"
                            type="email"
                            autoFocus
                            autoCapitalize="off"
                            className="form-input"
                            value={form.data.email}
                            onChange={(event) => form.setData('email', event.target.value)}
                        />
                        {form.errors.email && <div className="form-error">{form.errors.email}</div>}
                        <label className="mt-6 block" htmlFor="password">
                            Password
                        </label>
                        <input
                            id="password"
                            type="password"
                            className="form-input"
                            value={form.data.password}
                            onChange={(event) => form.setData('password', event.target.value)}
                        />
                        {form.errors.password && <div className="form-error">{form.errors.password}</div>}
                        <label className="mt-6 flex items-center select-none" htmlFor="remember">
                            <input
                                id="remember"
                                type="checkbox"
                                className="mr-1"
                                checked={form.data.remember}
                                onChange={(event) => form.setData('remember', event.target.checked)}
                            />
                            <span className="text-sm">Remember Me</span>
                        </label>
                    </div>
                    <div className="flex border-t border-gray-100 bg-gray-100 px-10 py-4">
                        <button type="submit" className="btn-indigo ml-auto" disabled={form.processing}>
                            Login
                        </button>
                    </div>
                </form>
            </div>
        </div>
    );
}
