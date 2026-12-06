import { Head, Link, useForm } from '@inertiajs/react';
import type { FormEvent, ReactNode } from 'react';

type UserForm = {
    first_name: string;
    last_name: string;
    email: string;
    password: string;
    owner: boolean;
    photo: File | null;
};

type TextField = 'first_name' | 'last_name' | 'email' | 'password';

export default function Create() {
    const form = useForm<UserForm>('UsersCreate', {
        first_name: '',
        last_name: '',
        email: '',
        password: '',
        owner: false,
        photo: null,
    });

    function store(event: FormEvent) {
        event.preventDefault();
        form.post('/users');
    }

    function textInput(field: TextField, label: string, type = 'text', autoComplete?: string) {
        return (
            <Field id={field} label={label} error={form.errors[field]}>
                <input
                    id={field}
                    type={type}
                    autoComplete={autoComplete}
                    className="form-input"
                    value={form.data[field]}
                    onChange={(event) => form.setData(field, event.target.value)}
                />
            </Field>
        );
    }

    return (
        <main>
            <Head title="Create User" />
            <h1 className="mb-8 text-3xl font-bold">
                <Link className="text-indigo-400 hover:text-indigo-600" href="/users">
                    Users
                </Link>
                <span className="font-medium text-indigo-400">/</span> Create
            </h1>
            <div className="max-w-3xl overflow-hidden rounded-md bg-white shadow">
                <form onSubmit={store}>
                    <div className="-mr-6 -mb-8 flex flex-wrap p-8">
                        {textInput('first_name', 'First name')}
                        {textInput('last_name', 'Last name')}
                        {textInput('email', 'Email')}
                        {textInput('password', 'Password', 'password', 'new-password')}
                        <Field id="owner" label="Owner" error={form.errors.owner}>
                            <select
                                id="owner"
                                className="form-select"
                                value={String(form.data.owner)}
                                onChange={(event) => form.setData('owner', event.target.value === 'true')}
                            >
                                <option value="true">Yes</option>
                                <option value="false">No</option>
                            </select>
                        </Field>
                        <Field id="photo" label="Photo" error={form.errors.photo}>
                            <input
                                id="photo"
                                type="file"
                                accept="image/*"
                                className="form-input"
                                onChange={(event) => form.setData('photo', event.target.files?.[0] ?? null)}
                            />
                        </Field>
                    </div>
                    <div className="flex items-center justify-end border-t border-gray-100 bg-gray-50 px-8 py-4">
                        <button type="submit" className="btn-indigo" disabled={form.processing}>
                            Create User
                        </button>
                    </div>
                </form>
            </div>
        </main>
    );
}

function Field({ id, label, error, children }: { id: string; label: string; error?: string; children: ReactNode }) {
    return (
        <div className="w-full pr-6 pb-8 lg:w-1/2">
            <label className="form-label" htmlFor={id}>
                {label}:
            </label>
            {children}
            {error && <div className="form-error">{error}</div>}
        </div>
    );
}
